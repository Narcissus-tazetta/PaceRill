const en = {
  lang: "en",
  locale: "en_US",
  title: "PaceRill — Keep your Mac responsive during big uploads",
  description:
    "A macOS menu bar app that slows large uploads just enough to keep downloads, web pages, apps and calls responsive. Free and open source.",
  nav: {
    how: "How it works",
    install: "Install",
    data: "Usage data",
    faq: "FAQ",
    github: "GitHub",
  },
  switchLabel: "日本語",
  skip: "Skip to content",
  hero: {
    title: "Big uploads, without the lag.",
    lead: "While a backup, a sync or a large file upload fills your connection, everything else slows down. PaceRill watches the delay to your router and slows uploads, and large downloads, only as much as your network needs.",
    meta: "macOS 26+ · Free and open source · English and Japanese",
    primary: "Install",
    secondary: "View on GitHub",
  },
  menu: {
    label: "Illustration of the PaceRill menu during a large upload",
    caption: "The menu bar app during a large upload. Values are an example.",
    controlOff: "Turn Traffic Control Off",
    rows: [
      { icon: "mode", label: "Mode", value: "Automatic" },
      { icon: "state", label: "Status", value: "Running" },
      { icon: "traffic", label: "Up / Down", value: "182 / 4.1 Mbps" },
      { icon: "delay", label: "Delay (vs. base)", value: "5.4 ms (+2.6)" },
      { icon: "cap", label: "Limit", value: "↑190 / ↓960 Mbps" },
      { icon: "signal", label: "Signal", value: "First ISP hop" },
    ],
    graph: "Last 5 min · max 200 Mbps",
    legend: { up: "Up", delay: "Delay", limit: "Limit" },
    auto: "Automatic",
    off: "Off (pass-through)",
    fixed: "Fixed Limit",
    share: "Share Usage Data",
  },
  measure: {
    title: "Measured on the author’s Mac",
    caption:
      "Time to open a new connection while one large upload runs, on home Wi-Fi. Your network will differ; the trade-off is a slower upload.",
    rows: [
      { label: "Without PaceRill", value: "80 ms", width: 100 },
      { label: "With PaceRill", value: "21 ms", width: 26 },
      { label: "No upload at all", value: "16 ms", width: 20 },
    ],
    note: "Across the author’s tests with one and four parallel uploads, the upload itself ran 8–47% slower.",
  },
  how: {
    title: "How it works",
    items: [
      {
        id: "watch",
        title: "Watches the delay",
        body: "It pings your router, or the first device of your provider, a few times a second and learns how long a reply takes when nothing is uploading.",
      },
      {
        id: "pace",
        title: "Slows uploads just enough",
        body: "When an upload makes that delay grow, it lowers a speed limit until the delay comes back. When the upload ends, the limit goes away.",
      },
      {
        id: "builtin",
        title: "Uses what macOS already has",
        body: "The limit is applied with pf and dummynet, built into macOS. It works for every app, with no VPN and no proxy.",
      },
      {
        id: "menu",
        title: "Shows what it does",
        body: "The menu bar shows the current limit, the delay, a 5-minute graph, and lets you switch to Off or a fixed limit at any time.",
      },
    ],
  },
  install: {
    title: "Install",
    lead: "Download the installer and open it. PaceRill is not signed by an Apple developer, so macOS stops it the first time:",
    download: "Download PaceRill.pkg",
    howTo: [
      "Open the downloaded PaceRill.pkg. macOS says it was not opened. Click Done.",
      "Open System Settings → Privacy & Security, scroll down to Security, and click Open Anyway next to the message about PaceRill.pkg. Click Open Anyway again and enter your password.",
      "Follow the installer. It asks for your password once more.",
      "When it finishes, the router icon appears in the menu bar and the app asks once whether to share usage data.",
    ],
    installsTitle: "What it installs",
    copy: "Copy",
    copied: "Copied",
    copyFailed: "Couldn’t copy",
    steps: [
      "The menu bar app goes to /Applications and starts at login.",
      "A small background service runs as administrator to set the upload limit.",
      "Updates arrive by themselves, and each one is checked against a signature first.",
    ],
    latest: (version: string, date: string) => `Latest: v${version} · ${date}`,
    uninstallTitle: "Uninstall",
    uninstall: "Choose Uninstall PaceRill… in the menu. If the app is gone, run this in Terminal:",
  },
  data: {
    title: "Usage data, only if you agree",
    lead: "PaceRill has only been measured on a handful of networks. With your permission, it helps find out whether it works on yours.",
    agreeTitle: "When you agree",
    agree: [
      "Once a day, a summary of the day’s measurements is sent to the author.",
      "About 1 in 10 large uploads and downloads is left uncontrolled, to compare with and without PaceRill. The menu tells you while that happens.",
    ],
    sentTitle: "What is sent",
    sent: [
      "Delays to your router and your provider’s first device (where that device can’t be found, also whether the first four devices on the way answer, how fast (during uploads and downloads too), and what kind of address each has, never the address), traffic volume, the limit PaceRill chose",
      "Wi-Fi channel, signal strength and the number of nearby networks",
      "Names of the apps that upload or download the most (uncommon apps are replaced by a code), power state, Mac model, macOS version",
    ],
    neverTitle: "Never sent",
    never: ["What you send or receive", "Sites you visit", "Wi-Fi names", "IP and MAC addresses"],
    off: "The app asks once after installation, and Share Usage Data in the menu turns it on or off at any time. When it is off, nothing is sent and everything is controlled.",
  },
  faq: {
    title: "FAQ",
    items: [
      {
        q: "Will my uploads get slower?",
        a: "Yes, somewhat. PaceRill trades some upload speed for responsiveness: in the author’s tests the upload ran 8–47% slower. If you need a transfer to finish as fast as possible, choose Off in the menu.",
      },
      {
        q: "Which Macs work?",
        a: "macOS 26 or later. The app and service are built for both Apple Silicon and Intel, but only Apple Silicon has been tested.",
      },
      {
        q: "Why does it need an administrator password?",
        a: "Limiting other apps’ traffic with pf and dummynet requires root. The service only changes its own pf rules, and removes them when it stops or is uninstalled.",
      },
      {
        q: "Why isn’t it signed by an Apple developer?",
        a: "PaceRill is a personal project without an Apple Developer Program membership. That is why macOS stops the installer the first time; Install above shows how to allow it. The source code is on GitHub, and every update is verified with a signature before it is installed.",
      },
      {
        q: "Does it work with a VPN or wired Ethernet?",
        a: "It controls whatever connection is your default route. VPNs and wired connections have not been measured yet.",
      },
    ],
  },
  footer: {
    github: "GitHub",
    releases: "Releases",
    license: "MIT License",
    note: "Apple and macOS are trademarks of Apple Inc. PaceRill is not affiliated with Apple.",
  },
};

type Dict = typeof en;

const ja: Dict = {
  lang: "ja",
  locale: "ja_JP",
  title: "PaceRill — 大きなアップロード中も Mac の通信を軽く",
  description:
    "大きなアップロードを必要なぶんだけ絞り、ダウンロード・Web 表示・アプリ・通話の反応を守る macOS のメニューバーアプリ。無料・オープンソース。",
  nav: { how: "しくみ", install: "インストール", data: "使用データ", faq: "FAQ", github: "GitHub" },
  switchLabel: "English",
  skip: "本文へ移動",
  hero: {
    title: "大きなアップロード中も、もたつかない。",
    lead: "バックアップや同期、大きなファイルの送信で回線が埋まると、ほかの通信まで遅くなります。PaceRill はルーターまでの遅れを見て、上りと大きな下りを回線に必要なぶんだけ絞ります。",
    meta: "macOS 26 以降 · 無料・オープンソース · 英語と日本語",
    primary: "インストール",
    secondary: "GitHub で見る",
  },
  menu: {
    label: "大きなアップロード中の PaceRill のメニュー(イメージ)",
    caption: "大きなアップロード中のメニューバーアプリ。数値は一例です。",
    controlOff: "通信制御をオフ",
    rows: [
      { icon: "mode", label: "モード", value: "自動調整" },
      { icon: "state", label: "状態", value: "動作中" },
      { icon: "traffic", label: "上り / 下り", value: "182 / 4.1 Mbps" },
      { icon: "delay", label: "遅れ(基準比)", value: "5.4 ms (+2.6)" },
      { icon: "cap", label: "上限", value: "↑190 / ↓960 Mbps" },
      { icon: "signal", label: "信号", value: "ISP 最初の機器" },
    ],
    graph: "直近5分 / 最大 200 Mbps",
    legend: { up: "上り", delay: "遅れ", limit: "上限" },
    auto: "自動調整",
    off: "オフ(素通し)",
    fixed: "固定上限",
    share: "使用データを送信",
  },
  measure: {
    title: "作者の Mac での測定",
    caption:
      "自宅の Wi-Fi で大きなアップロードを 1 本流している間に、新しい接続を開くのにかかった時間。回線によって結果は変わります。代わりにアップロードは遅くなります。",
    rows: [
      { label: "PaceRill なし", value: "80 ms", width: 100 },
      { label: "PaceRill あり", value: "21 ms", width: 26 },
      { label: "アップロードなし", value: "16 ms", width: 20 },
    ],
    note: "作者の測定(アップロード 1 本と 4 本並列)では、アップロード自体は 8〜47% 遅くなりました。",
  },
  how: {
    title: "しくみ",
    items: [
      {
        id: "watch",
        title: "遅れを見張る",
        body: "ルーター(またはプロバイダーの最初の機器)に 1 秒に数回 ping を送り、上りがないときの返事の速さを覚えます。",
      },
      {
        id: "pace",
        title: "上りを必要なぶんだけ絞る",
        body: "上りのせいで遅れが伸びたら、遅れが戻るまで上限を下げます。上りが終われば上限も外れます。",
      },
      {
        id: "builtin",
        title: "macOS の内蔵機能で",
        body: "上限は macOS 内蔵の pf と dummynet でかけます。VPN もプロキシも使わず、どのアプリの通信にも効きます。",
      },
      {
        id: "menu",
        title: "やっていることが見える",
        body: "メニューバーで、いまの上限・遅れ・直近 5 分のグラフを確認でき、いつでもオフや固定上限に切り替えられます。",
      },
    ],
  },
  install: {
    title: "インストール",
    lead: "インストーラをダウンロードして開きます。Apple の開発者署名が無いので、初回は macOS に止められます:",
    download: "PaceRill.pkg をダウンロード",
    howTo: [
      "ダウンロードした PaceRill.pkg を開きます。開かれなかったと表示されるので「完了」を押します。",
      "システム設定の「プライバシーとセキュリティ」を開き、下の「セキュリティ」までスクロールして、PaceRill.pkg についての表示の横にある「このまま開く」を押します。もう一度「このまま開く」を押し、パスワードを入れます。",
      "インストーラの案内に沿って進めます。もう一度パスワードを聞かれます。",
      "終わるとメニューバーにルーターのアイコンが出て、使用データを送るかどうかをアプリが 1 回だけ聞きます。",
    ],
    installsTitle: "入れるもの",
    copy: "コピー",
    copied: "コピーしました",
    copyFailed: "コピーできません",
    steps: [
      "メニューバーのアプリを「アプリケーション」に入れ、ログイン時に起動します。",
      "上りの上限をかけるため、小さなサービスが管理者権限で常駐します。",
      "更新は自動で届き、入れる前に毎回署名を確かめます。",
    ],
    latest: (version: string, date: string) => `最新: v${version} · ${date}`,
    uninstallTitle: "アンインストール",
    uninstall:
      "メニューの「PaceRill をアンインストール…」を選びます。アプリが無いときはターミナルで:",
  },
  data: {
    title: "使用データは、同意したときだけ",
    lead: "PaceRill はまだ少しの回線でしか測れていません。同意してもらえれば、あなたの回線でも効いているかを確かめられます。",
    agreeTitle: "同意すると",
    agree: [
      "1 日 1 回、その日の測定のまとめを作者に送ります。",
      "効果を比べるため、大きな上りと下りのおよそ 1 割は制御しません。そのあいだはメニューに表示します。",
    ],
    sentTitle: "送るもの",
    sent: [
      "ルーターとプロバイダーの最初の機器までの遅れ(その機器が見つからない回線では、途中の 4 台目までが応答するか、その遅れ(上り下りの最中も)、アドレスの種類も。アドレスそのものは送りません)、通信量、PaceRill が決めた上限",
      "Wi-Fi のチャンネル・電波の強さ・近くの Wi-Fi の数",
      "上りや下りの多いアプリ名(一般的でないものは記号に置き換え)、電源の状態、機種、macOS のバージョン",
    ],
    neverTitle: "送らないもの",
    never: ["通信の中身", "見たサイト", "Wi-Fi の名前", "IP アドレス・MAC アドレス"],
    off: "インストールのあとにアプリが 1 回だけ聞き、メニューの「使用データを送信」でいつでもオンとオフを切り替えられます。オフのあいだは何も送らず、すべてを制御します。",
  },
  faq: {
    title: "FAQ",
    items: [
      {
        q: "アップロードは遅くなりますか?",
        a: "はい、ある程度は。反応の良さと引き換えに上りの速さを少し譲ります。作者の測定では 8〜47% 遅くなりました。とにかく早く送り終えたいときは、メニューでオフにしてください。",
      },
      {
        q: "対応する Mac は?",
        a: "macOS 26 以降です。アプリとサービスは Apple Silicon と Intel の両方向けに作っていますが、動作確認は Apple Silicon だけです。",
      },
      {
        q: "なぜ管理者のパスワードが要るのですか?",
        a: "pf と dummynet でほかのアプリの通信に上限をかけるには root 権限が必要なためです。サービスは自分の pf の規則だけを変え、止まるときやアンインストールのときに外します。",
      },
      {
        q: "Apple の開発者署名が無いのはなぜ?",
        a: "Apple Developer Program に入っていない個人の制作物だからです。そのため初回はインストーラが macOS に止められます。開き方は上の「インストール」にあります。ソースコードは GitHub にあり、更新は入れる前に毎回署名を確かめます。",
      },
      {
        q: "VPN や有線 LAN でも使えますか?",
        a: "既定の経路になっている接続を制御します。VPN と有線 LAN での効果はまだ測っていません。",
      },
    ],
  },
  footer: {
    github: "GitHub",
    releases: "Releases",
    license: "MIT ライセンス",
    note: "Apple および macOS は Apple Inc. の商標です。PaceRill は Apple とは無関係です。",
  },
};

export const dictionaries = { ja, en } as const;
export type Lang = keyof typeof dictionaries;
export type { Dict };

export const repo = "https://github.com/Narcissus-tazetta/PaceRill";
export const downloadUrl = `${repo}/releases/latest/download/PaceRill.pkg`;
export const uninstallCommand = "sudo sh /usr/local/libexec/pacerill/uninstall.sh";
export const siteUrl = "https://pacerill.prason.dev";
