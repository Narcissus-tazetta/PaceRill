<script lang="ts">
    let { name, size = 22 }: { name: string; size?: number } = $props();
</script>

<svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    {#if name === "watch"}
        <path d="M3 12h3l2-5 4 10 2-5h7" />
    {:else if name === "pace"}
        <path d="M4 18V9M10 18V5M16 18v-6M22 18H2" />
    {:else if name === "builtin"}
        <rect x="3" y="4" width="18" height="13" rx="2" /><path d="M8 21h8M12 17v4" />
    {:else}
        <path d="M4 5h16v14H4z" /><path d="M4 9h16M8 13h3M8 16h6" />
    {/if}
</svg>
