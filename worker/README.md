# PaceRill 観測結果の受け口(Cloudflare Worker + R2)

友だちの Mac から届く観測結果(`logs/<friend>/<日時>.jsonl.gz`)と、公開版から 1 日 1 回届く報告(`reports/<ID>/<UTC の日付>.jsonl.gz`)を R2 に保存し、友だち用のインストーラ(`dist/`)を配る。

| 経路 | 用途 | 認証 |
|---|---|---|
| `GET /ping` | 到達確認 | なし |
| `GET /dist/<file>` | 友だち用のインストーラとパッケージ(R2 の `dist/`) | なし |
| `PUT /upload/<friend>/<日時>.jsonl.gz` | 友だちの観測結果(25 MB まで) | `Bearer HMAC-SHA256(MASTER_KEY, friend)` |
| `POST /v1/register` | 公開版の ID と鍵を発行。返事は `{"id":"p-<16 桁の 16 進>","key":"<64 桁>"}` (201) | なし。送り元 IP ごとに 1 分 5 回まで(超えると 429) |
| `PUT /v1/report/<id>` | 公開版の 1 日分の報告(gzip、5 MB まで) | `Bearer <key>` |

- 公開版の鍵は `HMAC-SHA256(MASTER_KEY, "report:" + id)` なので、受け口は何も保存せずに確かめられる。
- 報告は UTC の日付ごとに 1 件。同じ日の 2 件目は 409(送り手は届いた扱いにする)。日付は受け口の時計で決める。
- 返事: 201 保存した、409 その日はもう届いている、400 経路の形が違う、401 鍵が違う、403 止めた ID、411 長さなし、413 大きすぎる。

## 初回設定(自分の Cloudflare アカウントで一度だけ)

```bash
cd worker
npx wrangler login
npx wrangler r2 bucket create pacerill-data
openssl rand -hex 32 > .master-key
npx wrangler secret put MASTER_KEY < .master-key
npx wrangler deploy
```

`deploy` が表示する URL(`https://pacerill.<アカウント>.workers.dev`)を `worker/.url` に1行で保存する。`.master-key` と `.url` は配布しない。

## 配る

```bash
dist/build-dist.sh
```

表示されたコマンドで `dist/out/` の2ファイルを R2 の `dist/` にアップロードし、友だちごとの招待コマンドを作る。

```bash
dist/make-invite.sh friend-aoi
```

## 受け取る・止める

```bash
npx wrangler r2 object get pacerill-data/logs/friend-aoi/20261126-120000.jsonl.gz --file x.jsonl.gz --remote
```

- 友だち1人(または公開版の ID 1 つ)を止める: `npx wrangler secret put REVOKED` に `friend-aoi,p-0123456789abcdef` のようにカンマ区切りで入れる。
- 全員を止める: `MASTER_KEY` を入れ替える(以後のトークンはすべて無効)。
- 悪用対策: `/v1/register` は Worker の流量制限(`wrangler.toml` の `REGISTER_LIMITER`)で絞る。`/upload/` には Cloudflare の WAF でレート制限を付けておくとよい。

## ローカルで試す

```bash
cd worker
npx wrangler dev --local --port 8799     # .dev.vars の MASTER_KEY を使う
curl -X POST http://127.0.0.1:8799/v1/register
```
