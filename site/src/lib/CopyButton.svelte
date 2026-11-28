<script lang="ts">
    let { text, label, done, failed }: { text: string; label: string; done: string; failed: string } = $props();

    let status = $state<"idle" | "copied" | "failed">("idle");
    let timer: ReturnType<typeof setTimeout> | undefined;

    async function copy() {
        clearTimeout(timer);
        try {
            await navigator.clipboard.writeText(text);
            status = "copied";
        } catch (error) {
            // Clipboard access can be denied by the browser or a permission policy; the command stays selectable by hand.
            console.error("Copy to clipboard failed:", error);
            status = "failed";
        }
        timer = setTimeout(() => (status = "idle"), status === "failed" ? 4000 : 1800);
    }
</script>

<button type="button" class="copy" class:copied={status === "copied"} class:failed={status === "failed"} onclick={copy}>
    {status === "copied" ? done : status === "failed" ? failed : label}
</button>
<span class="status" role="status">{status === "copied" ? done : status === "failed" ? failed : ""}</span>

<style>
    .copy {
        flex: none;
        padding: 6px 12px;
        border: 1px solid var(--line-strong);
        border-radius: 8px;
        background: var(--surface);
        color: var(--fg);
        font: inherit;
        font-size: 12px;
        cursor: pointer;
        touch-action: manipulation;
        transition:
            background 0.2s,
            border-color 0.2s;
    }

    .copy:hover {
        border-color: var(--muted);
    }

    .copy.copied {
        border-color: var(--accent);
        color: var(--accent);
    }

    .copy.failed {
        border-color: var(--danger);
        color: var(--danger);
    }

    /* Visually hidden but announced, so the button's own name does not change under the screen reader. */
    .status {
        position: absolute;
        width: 1px;
        height: 1px;
        overflow: hidden;
        clip-path: inset(50%);
        white-space: nowrap;
    }
</style>
