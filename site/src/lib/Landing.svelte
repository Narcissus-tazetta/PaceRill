<script lang="ts">
    import { asset, resolve } from "$app/paths";
    import CopyButton from "./CopyButton.svelte";
    import Icon from "./Icon.svelte";
    import MenuMock from "./MenuMock.svelte";
    import { dictionaries, installCommand, repo, reviewCommand, siteUrl, uninstallCommand, type Lang } from "./i18n";

    let { lang, release }: { lang: Lang; release: { version: string; date: string } | null } = $props();

    const t = $derived(dictionaries[lang]);
    const other = $derived(lang === "ja" ? "en" : "ja");
    const pageUrl = { en: `${siteUrl}/`, ja: `${siteUrl}/ja/` } as const;

    function rememberLang() {
        try {
            localStorage.setItem("lang", other);
        } catch {
            // Storage can be blocked; the link still navigates, only the choice is not remembered.
        }
    }
</script>

<svelte:head>
    <title>{t.title}</title>
    <meta name="description" content={t.description} />
    <link rel="canonical" href={pageUrl[lang]} />
    <link rel="alternate" hreflang="en" href={pageUrl.en} />
    <link rel="alternate" hreflang="ja" href={pageUrl.ja} />
    <link rel="alternate" hreflang="x-default" href={pageUrl.en} />
    <meta property="og:type" content="website" />
    <meta property="og:site_name" content="PaceRill" />
    <meta property="og:locale" content={t.locale} />
    <meta property="og:title" content={t.title} />
    <meta property="og:description" content={t.description} />
    <meta property="og:url" content={pageUrl[lang]} />
    <meta name="twitter:card" content="summary" />
</svelte:head>

<a class="skip" href="#main">{t.skip}</a>

<header>
    <div class="bar">
        <a class="brand" href={lang === "ja" ? resolve("/ja") : resolve("/")}>
            <img src={asset("icon.svg")} alt="" width="26" height="26" />
            <span translate="no">PaceRill</span>
        </a>
        <nav>
            <a href="#how">{t.nav.how}</a>
            <a href="#install">{t.nav.install}</a>
            <a href="#data">{t.nav.data}</a>
            <a href="#faq">{t.nav.faq}</a>
            <a href={repo}>{t.nav.github}</a>
            <a
                class="lang"
                href={other === "ja" ? resolve("/ja") : resolve("/")}
                hreflang={other}
                onclick={rememberLang}>{t.switchLabel}</a
            >
        </nav>
    </div>
</header>

<main id="main">
    <section class="hero">
        <div class="hero-inner">
            <div class="hero-copy">
                <h1>{t.hero.title}</h1>
                <p class="lead">{t.hero.lead}</p>
                <div class="cta">
                    <a class="primary" href="#install">{t.hero.primary}</a>
                    <a class="secondary" href={repo}>{t.hero.secondary}</a>
                </div>
                <p class="meta">{t.hero.meta}</p>
            </div>
            <MenuMock m={t.menu} />
        </div>
    </section>

    <section class="measure">
        <div class="inner measure-inner">
            <div>
                <h2>{t.measure.title}</h2>
                <p class="sub">{t.measure.caption}</p>
            </div>
            <div>
                <div class="bars">
                    {#each t.measure.rows as row, i (row.label)}
                        <span class="label">{row.label}</span>
                        <span class="bar-track"><span class="bar-fill" class:good={i === 1} class:base={i === 2} style:width="{row.width}%"></span></span>
                        <span class="value">{row.value}</span>
                    {/each}
                </div>
                <p class="note">{t.measure.note}</p>
            </div>
        </div>
    </section>

    <section id="how" class="section">
        <div class="inner">
            <h2>{t.how.title}</h2>
            <div class="grid">
                {#each t.how.items as item (item.id)}
                    <article class="feature">
                        <span class="icon"><Icon name={item.id} /></span>
                        <h3>{item.title}</h3>
                        <p>{item.body}</p>
                    </article>
                {/each}
            </div>
        </div>
    </section>

    <section id="install" class="section">
        <div class="inner narrow">
            <h2>{t.install.title}</h2>
            <p class="sub">
                {t.install.lead}
                {#if release}<span class="ver">{t.install.latest(release.version, release.date)}</span>{/if}
            </p>
            <div class="code install">
                <code translate="no">{installCommand}</code>
                <CopyButton text={installCommand} label={t.install.copy} done={t.install.copied} failed={t.install.copyFailed} />
            </div>
            <ul>
                {#each t.install.steps as step (step)}
                    <li>{step}</li>
                {/each}
            </ul>

            <h3>{t.install.reviewTitle}</h3>
            <p class="sub">{t.install.review}</p>
            <div class="code">
                <code translate="no">{reviewCommand}</code>
                <CopyButton text={reviewCommand} label={t.install.copy} done={t.install.copied} failed={t.install.copyFailed} />
            </div>

            <h3>{t.install.uninstallTitle}</h3>
            <p class="sub">{t.install.uninstall}</p>
            <div class="code">
                <code translate="no">{uninstallCommand}</code>
                <CopyButton text={uninstallCommand} label={t.install.copy} done={t.install.copied} failed={t.install.copyFailed} />
            </div>
        </div>
    </section>

    <section id="data" class="section">
        <div class="inner narrow">
            <h2>{t.data.title}</h2>
            <p class="sub">{t.data.lead}</p>
            <div class="data-cols">
                <article class="card wide">
                    <h3>{t.data.agreeTitle}</h3>
                    <ul>{#each t.data.agree as x (x)}<li>{x}</li>{/each}</ul>
                </article>
                <article class="card">
                    <h3>{t.data.sentTitle}</h3>
                    <ul>{#each t.data.sent as x (x)}<li>{x}</li>{/each}</ul>
                </article>
                <article class="card">
                    <h3>{t.data.neverTitle}</h3>
                    <ul>{#each t.data.never as x (x)}<li>{x}</li>{/each}</ul>
                </article>
            </div>
            <p class="data-off">{t.data.off}</p>
        </div>
    </section>

    <section id="faq" class="section">
        <div class="inner narrow">
            <h2>{t.faq.title}</h2>
            <div class="faq">
                {#each t.faq.items as item (item.q)}
                    <details>
                        <summary>{item.q}</summary>
                        <p>{item.a}</p>
                    </details>
                {/each}
            </div>
        </div>
    </section>
</main>

<footer>
    <div class="foot">
        <div class="links">
            <a href={repo}>{t.footer.github}</a>
            <a href="{repo}/releases">{t.footer.releases}</a>
            <span>{t.footer.license}</span>
        </div>
        <p>{t.footer.note}</p>
    </div>
</footer>

<style>
    .skip {
        position: absolute;
        top: 8px;
        left: 8px;
        z-index: 20;
        padding: 8px 14px;
        border-radius: 8px;
        background: var(--fg);
        color: var(--bg);
        font-weight: 600;
        text-decoration: none;
        transform: translateY(-200%);
    }

    .skip:focus-visible {
        transform: none;
    }

    header {
        position: sticky;
        top: 0;
        z-index: 10;
        border-bottom: 1px solid var(--line);
        background: var(--header);
        backdrop-filter: saturate(180%) blur(20px);
    }

    .bar {
        display: flex;
        align-items: center;
        justify-content: space-between;
        max-width: var(--max);
        height: 52px;
        margin: 0 auto;
        padding: 0 24px;
    }

    .brand {
        display: flex;
        align-items: center;
        gap: 9px;
        font-weight: 600;
        text-decoration: none;
    }

    .brand img {
        border-radius: 6px;
    }

    nav {
        display: flex;
        align-items: center;
        gap: 24px;
        color: var(--muted);
        font-size: 13px;
    }

    nav a {
        text-decoration: none;
        transition: color 0.15s;
    }

    nav a:hover {
        color: var(--fg);
    }

    nav .lang {
        padding: 2px 10px;
        border: 1px solid var(--line-strong);
        border-radius: 999px;
    }

    .hero {
        padding: 72px 24px 80px;
    }

    .hero-inner {
        display: grid;
        grid-template-columns: minmax(0, 1fr) auto;
        gap: 56px;
        align-items: center;
        max-width: var(--max);
        margin: 0 auto;
    }

    h1 {
        max-width: 12em;
        text-wrap: balance;
        /* Japanese has no spaces; break between phrases instead of inside them. */
        word-break: auto-phrase;
        font-size: clamp(36px, 5.6vw, 60px);
        font-weight: 700;
        line-height: 1.08;
        letter-spacing: -0.03em;
    }

    .lead {
        max-width: 36em;
        margin-top: 20px;
        color: var(--muted);
        font-size: clamp(17px, 1.9vw, 19px);
        line-height: 1.55;
    }

    .cta {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: 8px 24px;
        margin-top: 30px;
    }

    .primary {
        padding: 10px 22px;
        border-radius: 999px;
        background: var(--accent-fill);
        color: #fff;
        font-weight: 500;
        text-decoration: none;
        transition: background 0.15s;
        touch-action: manipulation;
    }

    .primary:hover {
        background: var(--accent-fill-hover);
    }

    .secondary {
        color: var(--accent);
        text-decoration: none;
    }

    .secondary::after {
        content: " ›";
    }

    .secondary:hover {
        text-decoration: underline;
    }

    .meta {
        margin-top: 18px;
        color: var(--muted);
        font-size: 13px;
    }

    .section,
    .measure {
        padding: 88px 24px;
        border-top: 1px solid var(--line);
    }

    .measure {
        background: var(--bg-alt);
    }

    .inner {
        max-width: var(--max);
        margin: 0 auto;
    }

    .inner.narrow {
        max-width: 760px;
    }

    h2 {
        text-wrap: balance;
        word-break: auto-phrase;
        font-size: clamp(26px, 3.4vw, 36px);
        font-weight: 700;
        line-height: 1.2;
        letter-spacing: -0.02em;
    }

    h3 {
        font-size: 17px;
        font-weight: 600;
    }

    .sub {
        max-width: 60ch;
        margin-top: 10px;
        color: var(--muted);
    }

    .measure-inner {
        display: grid;
        grid-template-columns: minmax(0, 1fr) minmax(0, 1.1fr);
        gap: 56px;
        align-items: center;
    }

    .bars {
        display: grid;
        grid-template-columns: max-content 1fr max-content;
        gap: 16px 18px;
        align-items: center;
        font-size: 15px;
    }

    .bar-track {
        height: 12px;
        border-radius: 999px;
        background: var(--line);
    }

    .bar-fill {
        display: block;
        height: 100%;
        border-radius: 999px;
        background: var(--bar-without);
    }

    .bar-fill.good {
        background: var(--accent-fill);
    }

    .bar-fill.base {
        background: var(--line-strong);
    }

    .bars .value {
        font-weight: 600;
        font-variant-numeric: tabular-nums;
        text-align: right;
    }

    .note {
        margin-top: 20px;
        color: var(--muted);
        font-size: 13px;
    }

    .grid {
        display: grid;
        grid-template-columns: repeat(4, minmax(0, 1fr));
        gap: 40px 32px;
        margin-top: 44px;
    }

    .icon {
        display: inline-grid;
        place-items: center;
        width: 44px;
        height: 44px;
        margin-bottom: 16px;
        border-radius: 12px;
        background: var(--accent-soft);
        color: var(--accent);
    }

    .feature p {
        margin-top: 6px;
        color: var(--muted);
        font-size: 14px;
        line-height: 1.65;
    }

    .ver {
        display: inline-block;
        margin-left: 8px;
        padding: 1px 10px;
        border: 1px solid var(--line-strong);
        border-radius: 999px;
        color: var(--fg);
        font-size: 12px;
        font-variant-numeric: tabular-nums;
    }

    #install h3 {
        margin-top: 40px;
    }

    #install h3 + .sub {
        margin-top: 4px;
    }

    .code {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 12px;
        margin-top: 14px;
        padding: 12px 14px 12px 16px;
        border: 1px solid var(--line);
        border-radius: 12px;
        background: var(--bg-alt);
    }

    code {
        min-width: 0;
        font-family: var(--mono);
        font-size: 13px;
        /* Wrap instead of scrolling so the whole command is readable before it is run. */
        overflow-wrap: anywhere;
    }

    #install ul,
    #data ul {
        margin: 0;
        padding-left: 1.2em;
        color: var(--muted);
    }

    #install ul {
        display: grid;
        gap: 4px;
        margin-top: 18px;
    }

    .data-cols {
        display: grid;
        grid-template-columns: repeat(2, minmax(0, 1fr));
        gap: 16px;
        margin-top: 32px;
    }

    .card {
        padding: 22px 24px;
        border-radius: var(--radius);
        background: var(--bg-alt);
    }

    .card h3 {
        margin-bottom: 8px;
    }

    .card.wide {
        grid-column: 1 / -1;
    }

    .data-cols li {
        font-size: 14px;
    }

    .data-off {
        margin-top: 20px;
        color: var(--muted);
    }

    .faq {
        margin-top: 28px;
        border-top: 1px solid var(--line);
    }

    details {
        border-bottom: 1px solid var(--line);
    }

    summary {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 16px;
        padding: 18px 2px;
        font-size: 16px;
        font-weight: 600;
        list-style: none;
        cursor: pointer;
    }

    summary::-webkit-details-marker {
        display: none;
    }

    summary::after {
        content: "";
        flex: none;
        width: 8px;
        height: 8px;
        margin-right: 4px;
        border-right: 1.5px solid var(--muted);
        border-bottom: 1.5px solid var(--muted);
        transform: translateY(-2px) rotate(45deg);
        transition: transform 0.2s;
    }

    details[open] summary::after {
        transform: translateY(2px) rotate(-135deg);
    }

    details p {
        max-width: 64ch;
        padding: 0 2px 20px;
        color: var(--muted);
        font-size: 15px;
    }

    footer {
        padding: 32px 24px 48px;
        border-top: 1px solid var(--line);
        background: var(--bg-alt);
        color: var(--muted);
        font-size: 12px;
    }

    .foot {
        display: flex;
        flex-direction: column;
        gap: 10px;
        max-width: var(--max);
        margin: 0 auto;
    }

    .links {
        display: flex;
        flex-wrap: wrap;
        gap: 8px 20px;
    }

    .links a {
        text-decoration: none;
    }

    .links a:hover {
        color: var(--fg);
        text-decoration: underline;
    }

    @media (max-width: 900px) {
        .grid {
            grid-template-columns: repeat(2, minmax(0, 1fr));
        }

        .hero-inner,
        .measure-inner {
            grid-template-columns: minmax(0, 1fr);
            gap: 40px;
        }

        .hero-inner :global(.mock) {
            justify-self: center;
        }
    }

    @media (max-width: 560px) {
        .bar {
            padding: 0 16px;
        }

        nav {
            gap: 14px;
        }

        nav a:nth-child(-n + 4) {
            display: none;
        }

        .grid,
        .data-cols {
            grid-template-columns: minmax(0, 1fr);
        }

        .section,
        .measure {
            padding: 64px 16px;
        }

        .hero {
            padding: 44px 16px 56px;
        }

        .bars {
            grid-template-columns: 1fr max-content;
        }

        .bars .label {
            grid-column: 1 / -1;
            margin-bottom: -10px;
        }

        .code {
            align-items: flex-start;
        }
    }
</style>
