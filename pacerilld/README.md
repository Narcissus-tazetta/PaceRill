# pacerilld

大きな転送が回線を詰まらせないよう、Mac の上りと下りの通信に自動で上限を付ける試作デーモン。macOS 内蔵の pf と dummynet を使うため、Apple Developer Program の登録や NetworkExtension は不要。root 権限で動く。

## 使い方

```bash
cargo build --release
```

```bash
sudo target/release/pacerilld run --trace bench/data/pr_trace.jsonl
```

- `--mode auto|off`: 起動時のモード（既定 `auto`）。
- `--ctl PATH`: 制御ソケット（既定 `/tmp/pacerill.sock`）。起動したユーザー（`SUDO_UID`）だけが読み書きできる。
- `--ctl-group GROUP`: ソケットをそのグループに 0660 で開く（常駐用）。
- `--trace PATH`: 0.2 秒ごとの状態を JSON Lines で追記する。
- `--observe PATH`: 観測ログ（下記）を JSON Lines で追記する。常駐版は `/var/log/pacerill/observations.jsonl`（root:admin、0640）。

動いている間は root なしで操作できる。

```bash
target/release/pacerilld ctl status
```

```bash
target/release/pacerilld ctl mode fixed 100
```

`mode auto`（自動調整）、`mode off`（規則を外して上りも下りも素通し）、`mode fixed <Mbps>`（上りの固定上限）を切り替えられる。下りは `down auto`（自動調整、既定）、`down off`（下りは素通し）、`down fixed <Mbps>`（下りの固定上限）で、`mode off` の間は効かない。`down target <ms>` は下りの自動調整の閾値（既定 7 ms、ベンチ用）を変える。`queue <KB>` は通信ごとのキューの大きさ（既定 256 KB、ベンチ用）を変える。`target <ms>` は自動調整の閾値（既定 3 ms、ベンチ用）を変える。`noerror on|off` は dummynet の破棄を TCP にエラーとして返すかどうか（既定 on、ベンチ用）を変える。変えるときにキューの中身が捨てられることがあるので、転送の合間に使う。`trial on|off` は上りと下りの試し上げ（後述、既定 on、ベンチ用）を変える。`dn` は dummynet の通信ごとの記録（宛先、待ちのパケット数とバイト数、累計、破棄数、`via` は上りのキューが `queue`・下りが `down`）を JSON で返す。`dnctl queue show` はカーネルと構造体の大きさが食い違っていて2件目以降が崩れるため、カーネルから直接読む。IPv6 の通信は、pf の都合で宛先にも送り元のアドレスが入る。Ctrl-C・SIGTERM・SIGHUP で終了すると、規則・キュー・パイプを消し、pf の有効化参照も返す。強制終了などで残った場合は次で消す。

```bash
sudo target/release/pacerilld cleanup
```

## 常駐化（LaunchDaemon）

```bash
sudo launchd/install.sh
```

バイナリを root 所有の `/usr/local/libexec/pacerill/pacerilld` にコピーし、`/Library/LaunchDaemons/com.pacerill.pacerilld.plist` を置いて起動する。起動時に自動で立ち上がり、落ちたら launchd が 10 秒間隔で再起動する（起動時に既定経路がないときも同様）。制御ソケットは `/var/run/pacerill.sock`（root:admin、0660）で、`pacerilld ctl` はこのソケットがあれば自動で使う。ログは `/var/log/pacerill.log`。開発用に別の `pacerilld run` が動いていると install は断る。

```bash
sudo launchd/uninstall.sh
```

## 観測ログ

制御の挙動は変えず、どんな環境でどの機能が効いたかを後から読めるように、環境と制御の状態を記録する。上り 10 Mbps 超の続く区間（3 秒未満は除く、5 秒下回ると終わり）を「上りの区間」、それ以外で下りも静かな時間を 5 分ごとの「待機」として集計する。書き込みと外部コマンドは専用スレッドで行い、制御ループは待たない。16 MB を超えたら `.1` に回し、古い方は 1 世代だけ残す。

| `type` | 内容 |
|---|---|
| `start` | 起動時の既定パラメータ、OS・機種 |
| `network` | 既定経路の種別（Wi-Fi か有線か）と、ルーター MAC のハッシュから作ったネットワーク ID（`net`）。ARP が引けないときは ID がゲートウェイ IP のハッシュになり `router_mac_known` が false。ルーターのメーカー部分（`router_oui`、MAC がランダムなら null）、VPN が既定経路を持っているときはその名前（`default_via_tunnel`、観測は手前の物理回線） |
| `upload` | 上りの区間: 時間、上り速度・上限・遅れ（RTT）の分布、待機時の RTT に対する上昇（`rise_ms`、3・10 ms 超の割合）、上限が上りを縛っていた割合、減速・増速の回数、減速後に遅れが残った回数（`cuts`）、試し上げの回数と結果（`trials`）、ping の応答が欠けた tick 数（`unanswered_ticks`。`some` は 1 回でも欠けた数、`most` は RTT の代わりに 1000 ms を使った数。`idle` にもある）、基準 RTT の出所、一瞬止め、ping（ゲートウェイ・ISP 機器）の分布と損失、遅れの山の周期、区間全体を 60 点以内に間引いた上り・上限・RTT の推移、区間中の TCP 接続時間、プロセス別の上り量・再送量（上位 5）、インターフェースのエラー・破棄、dummynet の破棄、デーモン自身の CPU、電源・負荷 |
| `download` | 下りの区間（受信 20 Mbps 超が続く間）: `upload` と同じ項目のうち下りに当てはまるもの。`q_ms` は制御の基準 RTT からの上昇。プロセス別は下り量の上位 5（`top_download`） |
| `idle` | 待機: RTT と ping の分布・損失、遅れの山の周期（AWDL など）、信号の途切れ、tick の遅れ、ISP 機器を信号にできていない理由（`hop_why`、`upload`・`download` にもある） |
| `wifi` | 2 種類ある。`source: corewlan`（5 分ごと・上りの区間の前後）は PHY、チャンネル・帯域・幅、電波強度・ノイズ、送信レート・電力で、スキャンしない。`source: system_profiler`（30 分ごと、上りの区間中は行わない）は MCS、近所の Wi-Fi の数と同じチャンネルの数を足す。SSID は読まない。後者はスキャンが約 9 秒かかり、その間ゲートウェイへの ping の約 3 割が 20 ms 超になる（2026-11-23 実測）ため、その区間と終了後 1.5 秒に送った ping は遅れの統計に入れない |
| `sample` | 1 分ごと（上りの区間中を除く）: 電源・低電力モード・CPU 速度制限、負荷、AWDL の稼働、インターフェースのエラー、接続時間 |
| `event` | モード・信号・信号源の変化、スリープや停止による tick の空き（`gap`）、ネットワーク変更、制御の一時停止、`link`（ネットワークに入った時と ISP 機器が見つかった時の、信号源・ISP 機器の IPv6 先頭 32 ビット `hop_prefix32`・探索失敗の理由）、`ipv4_path`（IPv6 の探索で ISP 機器が見つからないネットワークで、起動ごとに 1 回、IPv4 の 1〜4 段目を `traceroute -I` と `ping` で調べた結果。段ごとのアドレスの種類 `kind`（`private_10`・`private_172`・`private_192`・`cgnat`・`link_local`・`public`、無応答は null）・ゲートウェイかどうか・ping 5 回の応答数 `echo` と RTT。開始時に転送中だったかは `busy`。アドレスは記録しない）。`pinged_ttl` は以後も ping を続ける段で、4 回以上応答した宅外の最初の機器（無ければ宅内の 2 台目のルーター）。ゲートウェイと同じソケットから 0.5 秒ごとに送り、結果を `upload`・`download`・`idle` の `hop4_ping` に入れる。制御には使わず、使用データの送信がオンのときと観測専用の実行のときだけ送る |

`hop_why` は ISP 機器を探している（自動）のにゲートウェイを信号にしている間だけ入る。`no_ipv6_route`（IPv6 の経路が無い）、`no_time_exceeded`（ホップ数制限 2・3 の echo に Time Exceeded が返らない）、`no_echo`（見つけた機器が echo に答えない）、`search_error`（探索の失敗）、`hop_stopped_answering`（使っていた機器が答えなくなった）のいずれか。ISP 機器を使えているとき、探索を切っているときは null。

TCP 接続時間は 1.1.1.1:443 に数秒おき（上りの区間中は 5 秒、待機中は 1 分）に接続して閉じる。プロセス別の値は `nettop` で、再送量は `re-tx` の累計の差。区間の最初の 3 秒分はプロセス別の差に入らない。

```bash
jq -c 'select(.type=="upload") | {net, dur_s, tx: .tx_mbps.p50, cap: .cap_mbps.p50, rise: .rise_ms.p50, over3: .rise_over_3ms_frac, cuts, top: .counters.procs.top_upload[0].name}' /var/log/pacerill/observations.jsonl
```

## 観測専用の期間限定実行（友だちの Mac 用）

`pacerilld run --observe-only --observe PATH [--ctl PATH] [--session PATH]` は、pf・dummynet に一切触れず（`pfctl -E` も実行しない）、制御ソケットは読み取りのコマンド（`status`・`raw`・`dn`・`lastprobe`）だけ受け付ける。ログの `start` に `observe_only: true`、`mode` は `off`。root でなくても動くが、他プロセスの通信量（nettop）などは読めずログの `errors` に出る。

起動時に既定経路がなくても終了せず、使える経路が現れるまで待つ（ログには `shaping_paused` の理由が出る）。VPN が既定経路のときは `netstat -rn` の物理側の既定経路を使う。ISP 機器の探索や ICMP 受信が失敗しても止まらず、ルーターだけの観測になる。

`--session PATH` を付けると期間限定になる（`session.json`、root のみ 0600）。

- 集めるのは、導入から 72 時間たち、かつデーモンが 24 時間以上動いた時点まで。ずっとスリープしていた Mac のために、7 日で打ち切る。スリープ中の時間は動いた時間に数えない。経過は再起動しても引き継ぐ。
- 終わったら、ログを匿名化して gzip し、`PUT <upload_url>/upload/<friend_id>/<UTC日時>.jsonl.gz` で送る（curl、資格情報は stdin 経由）。失敗したら 30 分ごとに再試行し、送り始めから 3 日で諦める。同名のものがすでにある（409）のは送信済みとみなす。再起動しても、終了済みの状態から送信を続ける。
- 送信に成功するか 3 日たったら、plist・ソケット・ログ・インストール先（バイナリ、session.json）を消し、`launchctl bootout` する。

匿名化: `net` とネットワーク ID は session の salt（その Mac にだけ置き、一緒に消える）でハッシュし直す。`top_upload` のプロセス名は一般的なアプリとシステム部品以外を `app-<ハッシュ>` にする。文字列中の IPv4・IPv6・MAC は伏せる（`router_oui`・`hop_prefix32` は除く）。先頭に `export_meta`（友だち ID、導入時刻、動いた秒数、記録数）を付ける。

```bash
pacerilld export --log observations.jsonl --out out.jsonl.gz --id test --salt abc
sudo pacerilld doctor [--upload-url URL]
sudo pacerilld finish --session PATH [--discard]
```

`doctor` は導入前の診断（root、経路、ルーターの ping、ISP 機器、Wi-Fi、nettop、電源、1.1.1.1:443、送信先）。`finish` はいま送って終える（`--discard` は送らずに消す）。配布物の作り方・受け口は `dist/`・`worker/`。

## 仕組み

- **振り分け**: 既定経路のインターフェースから外へ出る TCP と UDP（宛先がプライベート・リンクローカル・マルチキャストのものは除く）を dummynet のパイプに通す。規則は `/etc/pf.conf` が用意している `com.apple/*` の下の anchor `com.apple/pacerill` に入れ、メインの規則は読み込み直さない。
- **公平キュー**: パイプの手前に `mask all` の WF2Q+ キューを置き、通信（5-tuple）ごとに別のキューに入れる。新しい接続の最初のパケットは大きな転送の後ろに並ばない。キューは通信ごとに 256 KB。
- **自動調整**: ルーター宛てに 0.1 秒ごとに ping を送り、0.2〜1.2 秒前に送った分の中央値（RTT）を 0.2 秒ごとに見る。
  - 基準: 自分の上りが 10 Mbps 未満の間に測った RTT（直近の約 1500 回分、長い転送中も保持）の中央値。閾値は 3 ms と「その上位 1 割との差（回線のふだんの揺れ）」の大きい方。応答の無い ping で RTT が分からなかった分は記録に入れない。待機中の記録が 25 回分に満たないとき（転送中に起動したときなど）は、直近 60 秒の最小値を基準、3 ms を閾値にする。
  - RTT が基準＋閾値を 2 回続けて超え、上りが 10 Mbps 超かつ下りの 8% 超なら、上限を 0.85 倍にする（1 秒に 1 回まで）。上限が実際の上りより大きく離れているとき（上りが上限の 75% 未満）は、上りの実測値の 0.85 倍にする。
  - 減速後の上限が実際の上りに効きそうなら、2.4 秒待って反応を見る。閾値を超える遅れが続き、上りが 10% 以上減っても RTT が 2 ms 以上改善しなければ、追加の減速を 4 秒保留する。`ctl status` の `cut_feedback` に観測中は `waiting`、保留中は `delay_persisted` が出る。
  - RTT が基準＋閾値以下で、上りが上限の 75% 以上なら、上限を 1.04 倍にする。
  - それ以外は上限を保つ。転送がない間も学んだ上限を保つ。
  - 試し上げ: 自分のせいでない遅れの山で削られ続けると、上限が低いまま戻らない。上限が上限いっぱいの上りで、それまでに見た上りの最大値の半分未満で、直近 10 秒に減速があれば（上限が約 13 Mbps 未満なら減速がなくても）、3 秒だけ上限を 2 倍にする。後半 2 秒の RTT の中央値が直前 6 秒の中央値＋ 3 ms（閾値の下限と同じ値）以下で、上りが 1.25 倍以上になっていれば、上げた上限から続ける。そうでなければ元に戻し、1.2 秒は減速も加速もせず、次に試すまでの間隔を倍にする（10 秒から最長 60 秒。成功するか転送が終わると 10 秒に戻る）。試している間は減速も一瞬止める測り直しもしない。`ctl status` の `trial` が true になる。
  - 信号（ISP 機器とゲートウェイ）を切り替えると基準と閾値は学び直すが、上限は引き継ぐ。ネットワークが変わったら、前に学んだ上限をネットワーク（ルーターの MAC、引けなければゲートウェイの IP）ごとに覚えておき、戻ってきたらそこから始める。覚えるのはデーモンが動いている間だけ。
- **下りの自動調整**: 届いた TCP と UDP（送り元がプライベートなどのものは除く）も、別のパイプと通信ごとの WF2Q+ キューに通す。回線が届けるより少し低い上限で受け取ると、詰まりがルーター（全部の通信が共有）からこの通信ごとのキューへ移り、送り手は ACK の戻りに合わせて遅くなる。上限は上りと同じ信号を見て同じ規則で決める。違いは、受け取った量と送った量を入れ替えて判断すること（上りの ACK を下りのせいにしない）、閾値が 7 ms であること（試し上げの合否も 7 ms で決める）、試し上げをするのは上限がそれまでに見た下りの最大値の 2 割未満のときだけであること（回線の速さに近い上限からの試し上げはほとんど失敗し、その間ほかの通信の遅れを増やす）、一瞬止める測り直しをしないこと（1 Gbps を 50 ms 絞ると 1 本の通信のキュー 1 MB を超えて捨てる）。このパイプに通すのは、下りの最中（受信 20 Mbps 超かつ上りの ACK より多い間と、その後 3 秒）で、自分の上り（送信 10 Mbps 超かつ下りの ACK より多い）がない間だけ。上りのパイプが混んでいる間に届いたパケットをこのパイプに通すと、上限に余裕があってもゲーム型 UDP の返事が 60〜200 ms 遅れたため、上りと下りが同時のときは上りだけを絞る。上りの ACK もこのパイプを通るので、上限は今の上りの 1 割より下げない。
- **信号がないとき**: ルーターが 3 秒間 ping に応えないと上限を外し、その旨を標準エラーに出す。

## 制約

- TCP・UDP 以外（ICMP、ESP など）は上りも下りも制御しない。pf は dummynet から戻ったパケットを、一致した規則の次から評価し直すため、全プロトコル向けの規則を足すと TCP・UDP が 2 回パイプを通って上限が半分になる。
- アプリ単位では選べない。外との上り全体・下り全体が対象。
- 下りは Mac に届いてから絞るので、0.5 秒未満で終わる下りや、同じ Wi-Fi の他の機器の下りには効かない。
- 自動調整の信号はルーター宛ての IPv4 ping。ルーターより先で詰まる回線では信号が弱い。
- 同じ Mac で ICMP ソケットを別に開くと（他の ping ツールなど）、macOS は応答の多くを片方にしか渡さないため、信号が欠ける。
- 送受信量はインターフェース全体のカウンターで測るため、LAN 内の大きな転送も上りとして数える。
- dummynet を通る 1 本の TCP は、上限の約 85〜90% しか使わない（上限 60 Mbps で 53.4 Mbps）。
