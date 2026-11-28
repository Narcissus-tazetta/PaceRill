# PaceRill(メニューバーアプリ)

macOS のメニューバーに常駐し、pacerilld(LaunchDaemon)の状態表示とモード切替を行う Swift(AppKit)アプリ。メニューバーのルーターのアイコン(Material Symbols Outlined の router)を押すと、システム標準のメニューが開く。Dock には出ない。表示は Mac の言語に合わせて英語か日本語(`-AppleLanguages '(ja)'` で 1 回だけ切り替えられる)。

- 状態: モード・動作状態・上り/下り・遅れ(基準比)・上限・信号・回線
- グラフ: 直近5分の上り・遅れ・上限(凡例で切替)
- モード切替: 自動調整 / オフ / 固定上限(50・100・200・500 Mbps、サブメニュー)
- 比較区間: デーモンが `holdout: true` を返すあいだ、状態を「比較中」にして説明を出す
- 安全停止: `safety_off` に理由があるあいだ、先頭に赤字で出す
- 使用データを送信: `report` があるときだけ出す。チェックで `report on|off` を送り、最後に送った時刻を添える
- アップデートを確認…(Sparkle 2.10.1。`SUFeedURL` と `SUPublicEDKey` がある配布用ビルドだけ有効)
- 自動更新: 裏で取得し終えたら、Sparkle 標準の「インストールして再起動」の案内を出す。アプリは前面に出さない(ほかのアプリで打った Return で再起動しないように)。押さなければ終了時に入り、その後は次のログインまで起動しない
- PaceRill をアンインストール…(同梱の `uninstall.sh` を管理者権限で実行して終了する)
- 下端にアプリとデーモンの版数(デーモンが `version` を返すとき)
- AWDL とチャンネルの助言: 5 GHz 接続のとき、Wi-Fi のチャンネルと AWDL の送信予定を比べ、Wi-Fi から離れる時間があればルーターに合わせるべきチャンネルを示す(root 不要、確認に約11秒)。2.4 GHz 接続のときは判定しない

デーモンの制御ソケット(`/var/run/pacerill.sock`、なければ `/tmp/pacerill.sock`)に1秒ごとに問い合わせる。デーモンがなければメニューの先頭に理由を出す。`version`・`holdout`・`report`・`safety_off` が無い古いデーモンでは、その表示を出さない。

- `Sources/PaceRillCore`: デーモンとの通信・履歴・AWDL 判定・英日の文字列(`Resources/{en,ja}.lproj`、テストあり)
- `Sources/PaceRill`: メニューと各部品、Sparkle

## 組み立て

`.app` の組み立て(デーモンの同梱、Sparkle、ad-hoc 署名)は `dist/public/build-app.sh`。配布とリリースは [dist/public/README.md](../dist/public/README.md)。

## 開発用のインストール

```bash
pacerill-app/package/install.sh
```

この Mac 向けに組み立てて `~/Applications/PaceRill.app` に置き、ユーザー LaunchAgent `com.pacerill.ui` でログイン時に起動する(自動更新なし)。クラッシュしたときは launchd が 10 秒間隔で再起動し、メニューの「PaceRill を終了」で正常終了したときは再起動しない。ログは `~/Library/Logs/PaceRill-ui.log`。デーモンは別に `pacerilld/launchd/install.sh` で入れる。

```bash
pacerill-app/package/uninstall.sh
```

## テスト

```bash
swift test --package-path pacerill-app --skip testLive
```

`testLive` は実デーモン(`/var/run/pacerill.sock`)のモードを切り替えるので、計測中は外す。

デバッグビルドだけの確認用の仕掛け:

- 環境変数 `PACERILL_SOCKET=<パス>`: 実デーモンの代わりにそのソケットにつなぐ(偽のデーモンで比較区間・送信・安全停止の表示を出す)
- `-DumpMenu <フォルダ>`: メニューを開かずに各項目(`menu.txt`)と自前の部品の描画(`views.png`)を書き出して終了する。`-DumpToggleReport YES` で先に送信のオン/オフを 1 回切り替える
- `-PopUpMenu YES`: 起動 3 秒後に画面の固定位置へメニューを出す(メニューバーが混んでアイコンが隠れるとき用)

## 制約

- メニューバーの整理アプリやアイコンの多さで、アイコンが隠れることがある。
