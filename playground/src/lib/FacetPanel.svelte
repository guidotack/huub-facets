<script>
    // Thin Svelte wrapper around the framework-agnostic facet panel (web/panel.js).
    // The panel renders itself into a plain container via renderPanel(); the
    // orchestrator calls refresh() after every engine mutation.
    import { onMount } from 'svelte';
    import { renderPanel } from '../huub/panel.js';
    import '../huub/panel.css';

    export let app;
    export let handlers;

    let container;

    export function refresh() {
        if (container) {
            renderPanel(container, app, handlers);
        }
    }

    onMount(refresh);
</script>

<div class="facet-pane" class:busy={app && app.busy} bind:this={container}></div>
