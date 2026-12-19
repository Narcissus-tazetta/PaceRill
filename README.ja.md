# PaceRill

**大きなアップロード中も、もたつかない。**

[English](README.md) · **日本語**

PaceRill は、大きなアップロード中もダウンロード・Web 表示・アプリ・通話の反応を守る macOS のメニューバーアプリです。ルーターまでの遅れを見て、macOS 内蔵の pf と dummynet で上り(と大きな下り)を回線に必要なぶんだけ絞ります。VPN もプロキシも使わず、どのアプリの通信にも効きます。

公開ページ: https://pacerill.prason.dev/ja/

## インストール

macOS 26 以上が必要です。universal で配布していますが、動作確認は Apple Silicon だけです。

[PaceRill.pkg](https://github.com/Narcissus-tazetta/PaceRill/releases/latest/download/PaceRill.pkg) をダウンロードして開きます。PaceRill は ad-hoc 署名で公証も受けていないので、初回はインストーラが macOS に止められます:

1. PaceRill.pkg を開きます。開かれなかったと表示されるので「完了」を押します。
2. システム設定の「プライバシーとセキュリティ」で、PaceRill.pkg についての表示の横にある「このまま開く」を押し、もう一度「このまま開く」を押してパスワードを入れます。
3. インストーラの案内に沿って進めます。

入れたあと、使用データを送るかどうかをアプリが 1 回だけ聞きます。入れるもの:

- `/Applications/PaceRill.app`(あなたの持ち物にするので更新にパスワード不要。ログイン時に起動: `~/Library/LaunchAgents/com.pacerill.ui.plist`)
- 常駐サービス `pacerilld`(`/usr/local/libexec/pacerill/`、root で動く: `/Library/LaunchDaemons/com.pacerill.pacerilld.plist`)

## 使い方

メニューバーのルーターのアイコンでメニューが開きます。

- モード(自動調整・オフ・固定上限)、いまの上限、上り/下り、待機時との遅れの差、直近 5 分のグラフ
- **使用データを送信**: オン/オフと、最後に送った時刻
- **アップデートを確認…**: [Sparkle](https://sparkle-project.org) で更新し、毎回 EdDSA 署名を確かめます
- **PaceRill をアンインストール…**

メニューは Mac の言語に合わせて英語か日本語で表示します。

## 使用データ

インストール後にアプリが聞いたときに同意した場合だけ送ります。メニューからいつでもオンとオフを切り替えられます。

- 1 日 1 回、その日の測定のまとめを送ります: ルーターとプロバイダーの最初の機器までの遅れ(その機器が見つからない回線では、途中の 4 台目までが応答するか、その遅れ(上り下りの最中も)、アドレスの種類も。アドレスそのものは送りません)、通信量、PaceRill が決めた上限、Wi-Fi のチャンネル・電波の強さ・近くの Wi-Fi の数、上りや下りの多いアプリ名(一般的でないものは記号に置き換え)、電源の状態、機種、macOS のバージョン。
- 送らないもの: 通信の中身、見たサイト、Wi-Fi の名前、IP アドレス、MAC アドレス。
- 送信がオンのあいだは、効果を比べるため大きな上りと下りのおよそ 1 割を制御しません。そのあいだはメニューに表示します。オフならすべてを制御します。

## アンインストール

メニューの **PaceRill をアンインストール…** を選ぶか、次を実行します。

```sh
sudo sh /usr/local/libexec/pacerill/uninstall.sh
```

## ソースからビルド

Xcode 26 以上と Rust(stable)が要ります。

```sh
dist/public/build-app.sh            # dist/public/out/PaceRill.app(自動更新なし)
swift test --package-path pacerill-app
cargo test -p pacerilld
```

| フォルダ | 中身 |
| --- | --- |
| `pacerilld/` | 常駐サービス(Rust): pf/dummynet の制御、上限の自動調整、観測 |
| `pacerill-app/` | メニューバーのアプリ(Swift、AppKit) |
| `dist/public/` | アプリの組み立て、配布 zip、インストーラ、アンインストーラ。リリース手順は [dist/public/README.md](dist/public/README.md) |
| `worker/` | 使用データを受け取る Cloudflare Worker |
| `site/` | 公開ページ(SvelteKit) |

## ライセンス

[MIT](LICENSE)。メニューバーのアイコンは Material Symbols の「router」(Apache License 2.0、Google)です。
