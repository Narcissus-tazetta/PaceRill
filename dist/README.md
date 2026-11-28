# 観測版の配布

公開版の組み立て・インストーラ・リリース手順は [public/](public/README.md)。ここから下は友だち向けの観測版。

友だちの Mac に約3日の観測を入れ、匿名化した結果を自動で受け取り、跡形なく消すための一式。対象は macOS 26 以上（Apple Silicon・Intel の universal）。

- `build-dist.sh`: バイナリ（universal、ad-hoc 署名、最低 macOS 26）と `install.sh` を `out/` に作る
- `make-invite.sh <友だちID>`: 友だちが貼る1行コマンドを出す（`worker/.master-key`・`worker/.url` が要る）
- `install.sh.in`: インストーラの雛形（同意文、診断、導入）
- `com.pacerill.observe.plist`・`uninstall.sh`: 導入先。置き場所はコードの `session.rs` の定数と一致させる（テストが確かめる）
- 受け口（Cloudflare Worker + R2）と手順は `../worker/README.md`

Developer ID 署名も公証もしない。curl で取得したファイルには quarantine 属性が付かないため Gatekeeper に止められない（Safari・AirDrop 経由で渡すと止まる）。
