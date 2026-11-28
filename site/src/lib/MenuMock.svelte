<script lang="ts">
    import type { Dict } from "./i18n";

    let { m }: { m: Dict["menu"] } = $props();

    // Shapes follow the app's 5-minute graph: upload held just under the limit, delay staying near the base.
    const up = "0,92 20,90 30,40 44,30 60,26 80,28 100,25 120,27 140,24 160,28 180,26 200,25 220,27 240,26 256,25";
    const limit = "0,8 30,8 30,22 60,22 60,20 120,20 120,22 180,22 180,21 256,21";
    const delay = "0,84 30,80 40,62 52,74 70,78 90,76 110,79 130,77 150,78 170,76 190,79 210,77 230,78 256,77";

    const icons: Record<string, string> = {
        mode: "M3 5h6M13 5h4M3 10h2M9 10h8M3 15h8M15 15h2M11 3v4M7 8v4M13 13v4",
        state: "M2 10h3l2-5 3 10 2-5h6",
        traffic: "M6 16V4M3 7l3-3 3 3M14 4v12M11 13l3 3 3-3",
        delay: "M10 17a6 6 0 1 0 0-12 6 6 0 0 0 0 12ZM10 8v3l2 1M8 2h4",
        cap: "M3 14a7 7 0 1 1 14 0M10 14l3-4",
        signal: "M10 11v6M7 8a4 4 0 0 1 6 0M4.5 5.5a7.5 7.5 0 0 1 11 0",
    };
</script>

<figure class="mock">
    <div class="screen" role="img" aria-label={m.label}>
        <div class="menubar" aria-hidden="true">
            <svg viewBox="0 0 20 20" width="15" height="15"><path d="M3 8a10 10 0 0 1 14 0M5.5 10.5a6.5 6.5 0 0 1 9 0M8 13a3 3 0 0 1 4 0" /><circle cx="10" cy="15.5" r="1" /></svg>
            <span class="active">
                <svg viewBox="0 -960 960 960" width="16" height="16"><path class="fill" d="M200-120q-33 0-56.5-23.5T120-200v-160q0-33 23.5-56.5T200-440h400v-160h80v160h80q33 0 56.5 23.5T840-360v160q0 33-23.5 56.5T760-120H200Zm0-80h560v-160H200v160Zm80-40q17 0 28.5-11.5T320-280q0-17-11.5-28.5T280-320q-17 0-28.5 11.5T240-280q0 17 11.5 28.5T280-240Zm140 0q17 0 28.5-11.5T460-280q0-17-11.5-28.5T420-320q-17 0-28.5 11.5T380-280q0 17 11.5 28.5T420-240Zm140 0q17 0 28.5-11.5T600-280q0-17-11.5-28.5T560-320q-17 0-28.5 11.5T520-280q0 17 11.5 28.5T560-240ZM570-630l-58-58q26-24 58-38t70-14q38 0 70 14t58 38l-58 58q-14-14-31.5-22t-38.5-8q-21 0-38.5 8T570-630ZM470-730l-56-56q44-44 102-69t124-25q66 0 124 25t102 69l-56 56q-33-33-76.5-51.5T640-800q-50 0-93.5 18.5T470-730Z" /></svg>
            </span>
            <svg viewBox="0 0 20 20" width="15" height="15"><rect x="3" y="4" width="14" height="5" rx="2.5" /><rect x="3" y="11" width="14" height="5" rx="2.5" /></svg>
        </div>
        <div class="menu" aria-hidden="true">
            <div class="item">{m.controlOff}</div>
            <hr />
            {#each m.rows as row (row.icon)}
                <div class="row">
                    <svg viewBox="0 0 20 20" width="14" height="14"><path d={icons[row.icon]} /></svg>
                    <span class="label">{row.label}</span>
                    <span class="value">{row.value}</span>
                </div>
            {/each}
            <div class="graph">
                <div class="graph-head">{m.graph}</div>
                <svg viewBox="0 0 256 100" preserveAspectRatio="none">
                    <g class="grid"><line x1="0" y1="25" x2="256" y2="25" /><line x1="0" y1="50" x2="256" y2="50" /><line x1="0" y1="75" x2="256" y2="75" /></g>
                    <polyline class="s-limit" points={limit} />
                    <polyline class="s-delay" points={delay} />
                    <polyline class="s-up" points={up} />
                </svg>
                <div class="legend">
                    <span><i class="d-up"></i>{m.legend.up}</span>
                    <span><i class="d-delay"></i>{m.legend.delay}</span>
                    <span><i class="d-limit"></i>{m.legend.limit}</span>
                </div>
            </div>
            <hr />
            <div class="item check">{m.auto}</div>
            <div class="item">{m.off}</div>
            <div class="item sub">{m.fixed}</div>
            <hr />
            <div class="item check">{m.share}</div>
        </div>
    </div>
    <figcaption>{m.caption}</figcaption>
</figure>

<style>
    .mock {
        width: min(100%, 340px);
        margin: 0;
    }

    .screen {
        overflow: hidden;
        border-radius: 12px;
        box-shadow: var(--shadow);
    }

    svg {
        fill: none;
        stroke: currentColor;
        stroke-width: 1.4;
        stroke-linecap: round;
        stroke-linejoin: round;
    }

    .menubar {
        display: flex;
        align-items: center;
        justify-content: flex-end;
        gap: 14px;
        height: 28px;
        padding: 0 12px;
        background: var(--menu-bar);
        color: var(--fg);
    }

    .menubar circle,
    .menubar .fill {
        fill: currentColor;
        stroke: none;
    }

    .active {
        display: inline-grid;
        place-items: center;
        width: 28px;
        height: 22px;
        border-radius: 5px;
        background: var(--line-strong);
    }

    .menu {
        display: grid;
        gap: 1px;
        padding: 6px;
        background: var(--menu-bg);
        font-size: 13px;
        line-height: 1.35;
        text-align: left;
    }

    hr {
        width: calc(100% - 16px);
        margin: 4px auto;
        border: 0;
        border-top: 1px solid var(--line);
    }

    .item,
    .row {
        padding: 3px 10px;
        border-radius: 5px;
    }

    .item.check,
    .item.sub {
        display: flex;
        justify-content: space-between;
    }

    .item.check::after {
        content: "✓";
        font-weight: 600;
    }

    .item.sub::after {
        content: "›";
        color: var(--muted);
    }

    .row {
        display: grid;
        grid-template-columns: 14px max-content 1fr;
        gap: 8px;
        align-items: center;
    }

    .row svg {
        color: var(--muted);
    }

    .row .value {
        font-weight: 600;
        font-variant-numeric: tabular-nums;
        text-align: right;
        white-space: nowrap;
    }

    .graph {
        margin: 6px 4px 2px;
        padding: 8px 10px 8px;
        border: 1px solid var(--line);
        border-radius: 8px;
    }

    .graph-head {
        color: var(--muted);
        font-size: 11px;
    }

    .graph svg {
        display: block;
        width: 100%;
        height: 92px;
        margin: 6px 0;
    }

    .grid line {
        stroke: var(--line);
        stroke-width: 1;
        vector-effect: non-scaling-stroke;
    }

    polyline {
        stroke-width: 1.6;
        vector-effect: non-scaling-stroke;
    }

    .s-up {
        stroke: var(--series-up);
    }

    .s-delay {
        stroke: var(--series-delay);
    }

    .s-limit {
        stroke: var(--series-limit);
    }

    .legend {
        display: flex;
        gap: 14px;
        font-size: 11px;
    }

    .legend i {
        display: inline-block;
        width: 8px;
        height: 8px;
        margin-right: 5px;
        border-radius: 50%;
    }

    .d-up {
        background: var(--series-up);
    }

    .d-delay {
        background: var(--series-delay);
    }

    .d-limit {
        background: var(--series-limit);
    }

    figcaption {
        margin-top: 14px;
        color: var(--muted);
        font-size: 12px;
        text-align: center;
    }
</style>
