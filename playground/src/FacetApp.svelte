<script>
    // Dedicated Huub facet playground.
    //
    // Run = flatten the MiniZinc model (with the Huub library injected) to JSON
    // FlatZinc using the vendored, patched minizinc-js, then hand it to the Huub
    // facet WASM engine. The engine classifies facets (shown in the Facet pane)
    // and re-solves under the assumption stack; each solution is rendered back
    // through MiniZinc's output stage (solns2out) so ordinary output items and
    // `ide/vis.mzn` visualisations work exactly like the real playground.
    import { onMount, tick } from 'svelte';
    import Fa from 'svelte-fa';
    import { faPlay, faRotateRight } from '@fortawesome/free-solid-svg-icons';
    import { EditorState } from '@codemirror/state';

    import Editor from './lib/Editor.svelte';
    import Tabs from './lib/Tabs.svelte';
    import SplitPanel from './lib/SplitPanel.svelte';
    import Output from './lib/Output.svelte';
    import Visualisation from './lib/Visualisation.svelte';
    import FacetPanel from './lib/FacetPanel.svelte';
    import NewFileModal from './lib/NewFileModal.svelte';
    import ManageFilesModal from './lib/ManageFilesModal.svelte';
    import { getExtensions } from './lang';

    import * as MiniZinc from './huub/minizinc.mjs';
    import { HuubClient } from './huub/huub-client.js';
    import { HUUB_LIB } from './huub/huub-lib.generated.js';

    export let project;
    export let examples = [];

    let exampleIndex = 0;

    const BASE = import.meta.env.BASE_URL;
    // mzn-fzn is the built-in flatten target; -G huub supplies the redefinitions
    // and the facet predicate/annotation library.
    const FLATTEN_OPTIONS = {
        solver: 'org.minizinc.mzn-fzn',
        'globals-dir': '/minizinc/huub',
    };

    let ready = false;
    let busy = false;
    let booted = false;

    // ---- editor / tabs ----
    let editor;
    let files = [];
    let currentIndex = 0;
    $: currentFile = currentIndex < files.length ? files[currentIndex] : null;
    $: state = currentFile ? currentFile.state : null;
    const noopCheck = () => {};

    function openProject(p) {
        files = (p.files || []).map((f) => makeFile(f.name, f.contents || ''));
        currentIndex = 0;
    }

    async function selectTab(index) {
        if (editor && currentFile) {
            currentFile.state = editor.getState();
        }
        currentIndex = index;
        await tick();
        if (editor) editor.focus();
    }

    function snapshotCurrent() {
        if (editor && currentFile) {
            currentFile.state = editor.getState();
        }
    }

    // ---- file management (new / rename / close / reorder / import) ----
    let newFileRequested = false;
    let managingFiles = false;
    $: visibleFileCount = files.filter((f) => !f.hidden).length;

    function suffixOf(name) {
        return name.endsWith('.mzc.mzn')
            ? '.mzc.mzn'
            : name.substring(name.lastIndexOf('.'));
    }

    function modifyFile(index, options) {
        snapshotCurrent();
        const f = files[index];
        const merged = { ...f, ...options };
        if ('readOnly' in options) {
            merged.state = EditorState.create({
                doc: f.state.doc.toString(),
                extensions: getExtensions(
                    suffixOf(f.name),
                    noopCheck,
                    false,
                    options.readOnly,
                ),
            });
        }
        files = [...files.slice(0, index), merged, ...files.slice(index + 1)];
        selectTab(currentIndex);
    }

    function makeFile(name, contents = '') {
        const suffix = name.endsWith('.mzc.mzn')
            ? '.mzc.mzn'
            : name.substring(name.lastIndexOf('.'));
        return {
            name,
            hidden: name.endsWith('.mzc.mzn'),
            state: EditorState.create({
                doc: contents,
                extensions: getExtensions(suffix, noopCheck, false),
            }),
        };
    }

    function uniqueName(stem, suffix) {
        let name = `${stem}${suffix}`;
        let i = 2;
        while (files.find((f) => f.name === name)) name = `${stem}-${i++}${suffix}`;
        return name;
    }

    function newFile(suffix) {
        snapshotCurrent();
        const file = makeFile(uniqueName('Untitled', suffix));
        files = [...files, file];
        selectTab(files.length - 1);
        newFileRequested = false;
    }

    function importFiles(toOpen) {
        snapshotCurrent();
        const added = toOpen.map((f) => {
            const dot = f.name.endsWith('.mzc.mzn')
                ? f.name.length - 8
                : f.name.lastIndexOf('.');
            const stem = f.name.substring(0, dot).replaceAll(/[\/\\.]/g, '');
            return makeFile(
                uniqueName(stem, f.name.substring(dot)),
                f.contents,
            );
        });
        files = [...files, ...added];
        selectTab(files.length - 1);
        newFileRequested = false;
    }

    function rename(e) {
        const { index, name, suffix } = e.detail;
        snapshotCurrent();
        files = [
            ...files.slice(0, index),
            { ...files[index], name: name + suffix },
            ...files.slice(index + 1),
        ];
    }

    function closeFile(index) {
        snapshotCurrent();
        const createNew = visibleFileCount === 1 && !files[index].hidden;
        files = [
            ...files.slice(0, index),
            ...files.slice(index + 1),
            ...(createNew ? [makeFile('Untitled.mzn')] : []),
        ];
        selectTab(Math.min(currentIndex, files.length - 1));
    }

    function reorder(src, dest) {
        snapshotCurrent();
        const newFiles =
            src < dest
                ? [
                      ...files.slice(0, src),
                      ...files.slice(src + 1, dest + 1),
                      files[src],
                      ...files.slice(dest + 1),
                  ]
                : [
                      ...files.slice(0, dest),
                      files[src],
                      ...files.slice(dest, src),
                      ...files.slice(src + 1),
                  ];
        const newIndex = newFiles.indexOf(currentFile);
        files = newFiles;
        currentIndex = newIndex;
    }

    // ---- facet engine state (mirrors web/main.js `app`) ----
    const app = {
        client: null,
        state: null,
        stack: [],
        weights: null,
        weighing: false,
        descriptions: new Map(),
        initialRanges: {},
        baseForced: [],
        busy: false,
        message: null,
        ozn: null,
        // The example solution currently shown: the value of every candidate
        // (`facetValues`) and chain quantity (`chainValues`) in it.
        witness: null,
        // The redirection being looked at: the literal { index, value } and,
        // once found, the engine's { options, possible, impossible }.
        redirect: null,
    };

    let facetPanel;
    function refreshPanel() {
        if (facetPanel) facetPanel.refresh();
    }

    // ---- output / visualisation ----
    let output = [];
    let visualisation;
    let hasVisualisation = false;
    // The caption of the example solution shown: which point of the track it
    // belongs to.
    let witnessNote = '';

    // The number of active steps after the first `at` steps of the track.
    function activeCount(state, at) {
        return (state.track || []).filter(
            (s) =>
                s.kind !== 'drop' &&
                s.step < at &&
                !(s.droppedBy != null && s.droppedBy < at),
        ).length;
    }

    function describeWitness(state) {
        const n = activeCount(state, state.at);
        const steps = `${n} active step${n === 1 ? '' : 's'}`;
        if (state.at < state.length) {
            return `at step ${state.at} of ${state.length} (rolled back) — satisfies the ${steps} up to there`;
        }
        return n === 0
            ? '— one of the solutions of the model'
            : `— one of the solutions satisfying the ${steps} of your track`;
    }
    let activeTab = 'output'; // the Output/Visualisation column: 'output' | 'visualisation'
    // The tab the user picked explicitly for the current project, if any. A
    // model with a visualisation opens on it unless the user chose Output.
    let chosenTab = null;
    function showPane(tab) {
        activeTab = tab;
        chosenTab = tab;
    }
    let runStart = 0; // wall-clock origin so visualisation times are relative
    let splitMain = 62; // left column (editor + output) | facets divider, %
    let splitLeft = 60; // editor | output/visualisation divider, %

    onMount(async () => {
        openProject(project);
        // Absolute URLs: minizinc-js loads its worker from a blob: URL, and a
        // root-relative importScripts target is invalid in that opaque-origin
        // context, so resolve against the document first.
        // The build ID keeps the browser from reusing MiniZinc's worker and
        // WebAssembly files cached from an earlier build.
        const abs = (p) =>
            new URL(`${BASE}${p}?v=${__BUILD_ID__}`, window.location.href).href;
        await MiniZinc.init({
            workerURL: abs('minizinc/minizinc-worker.js'),
            wasmURL: abs('minizinc/minizinc.wasm'),
            dataURL: abs('minizinc/minizinc.data'),
        });
        app.client = new HuubClient();
        ready = true;
        // Analyse the starter model immediately so the panes aren't empty.
        run();
    });

    function pushOutput(record) {
        output = [...output, record];
    }

    function setBusy(b) {
        busy = b;
        app.busy = b;
        refreshPanel();
    }

    // Fold engine-supplied descriptions over any sidecar fallback.
    function mergeDescriptions(s) {
        for (const e of [
            ...(s.facets || []),
            ...(s.forced || []),
            ...(s.chains || []),
        ]) {
            if (e && e.label && e.description) {
                app.descriptions.set(e.label, e.description);
            }
        }
    }

    async function run() {
        if (!ready || busy) return;
        setBusy(true);
        booted = true;
        runStart = Date.now();
        // Reset prior run.
        output = [];
        app.stack = [];
        app.weights = null;
        app.message = null;
        app.state = null;
        app.initialRanges = {};
        app.baseForced = [];
        app.descriptions = new Map();
        app.ozn = null;
        app.witness = null;
        app.redirect = null;
        if (visualisation) visualisation.reset();
        hasVisualisation = false;
        activeTab = 'output';
        refreshPanel();

        snapshotCurrent();

        const run = { files: files.map((f) => f.name), output: [] };
        pushOutput(run);
        const emit = (m) => {
            run.output.push(m);
            output = output;
        };

        try {
            // ---- 1. flatten with the Huub library injected ----
            // Run the current model (or the only/first one) plus any data files;
            // other files are added to the FS so `include`s resolve but are not
            // themselves run as models.
            const modelFiles = files.filter(
                (f) =>
                    f.name.endsWith('.mzn') && !f.name.endsWith('.mzc.mzn'),
            );
            const modelFile =
                currentFile &&
                currentFile.name.endsWith('.mzn') &&
                !currentFile.name.endsWith('.mzc.mzn')
                    ? currentFile
                    : modelFiles[0];
            if (!modelFile) {
                emit({
                    type: 'error',
                    what: 'error',
                    message: 'No MiniZinc model file to run.',
                });
                emit({ type: 'exit', code: 1 });
                return;
            }
            const model = new MiniZinc.Model();
            for (const [name, contents] of Object.entries(HUUB_LIB)) {
                model.addFile(name, contents, false);
            }
            for (const f of files) {
                const use =
                    f === modelFile ||
                    f.name.endsWith('.dzn') ||
                    f.name.endsWith('.json');
                model.addFile(f.name, f.state.doc.toString(), use);
            }
            const flatten = model.flatten({ options: FLATTEN_OPTIONS });
            const visRegistrations = [];
            flatten.on('error', emit);
            flatten.on('warning', emit);
            flatten.on('trace', (t) => {
                if (t.section && t.section.startsWith('mzn_vis_')) {
                    visRegistrations.push(t);
                }
            });
            const { fzn, ozn } = await flatten;
            app.ozn = ozn;

            // ---- 2. register any visualisations (from flatten-time traces) ----
            for (const t of visRegistrations) {
                await registerVisualisation(t);
            }

            // ---- 3. initialise the facet engine ----
            const initial = await app.client.init(fzn);
            if (initial.error) {
                activeTab = 'output';
                emit({ type: 'error', what: 'error', message: initial.error });
                emit({ type: 'exit', code: 1 });
                return;
            }
            mergeDescriptions(initial);
            for (const c of initial.chains || []) {
                app.initialRanges[c.label] = c.range;
            }
            app.baseForced = initial.forced || [];
            app.state = initial;
            emit({ type: 'exit', code: 0 });
            refreshPanel();

            // ---- 4. show an initial solution ----
            await refreshSolution();
        } catch (e) {
            activeTab = 'output'; // show the error
            emit({
                type: 'error',
                what: 'error',
                message: String((e && e.message) || e),
            });
            emit({ type: 'exit', code: e && e.code != null ? e.code : 1 });
        } finally {
            setBusy(false);
        }
    }

    async function registerVisualisation(trace) {
        if (!hasVisualisation) {
            hasVisualisation = true;
            if (chosenTab !== 'output') activeTab = 'visualisation';
        }
        await tick();
        const file = files.find((f) => f.name === trace.message.url);
        let html = null;
        if (file) {
            html = file.state.doc.toString();
        } else {
            try {
                html = await MiniZinc.readStdlibFileContents(trace.message.url);
            } catch (e) {
                console.error(e);
                return;
            }
        }
        if (html == null) return;
        visualisation.addVisualisation(
            trace.section,
            html,
            trace.message.userData,
        );
    }

    // Re-solve under the current assumptions and render the witness through the
    // model's output stage. Routes the normal output to the Output pane and any
    // mzn_vis_* sections to the Visualisation pane.
    // Show the example solution for the point of the track in view (the end,
    // or the rolled-back point); with `another`, a different one.
    async function refreshSolution(another = false) {
        if (!app.ozn) return;
        const st = app.state;
        const at = st && st.track && st.at < st.length ? st.at : null;
        const res = await app.client.solution(at, another);
        if (another && res && res.noOther) {
            app.message = {
                text: 'No other example solution differs in the open properties.',
                kind: 'info',
            };
            refreshPanel();
            return;
        }
        const run = output[output.length - 1] || { files: [], output: [] };
        // Replace the previous solution display so the pane shows the *current*
        // witness rather than accumulating one per assertion.
        run.output = run.output.filter(
            (m) => m.type !== 'solution' && m.type !== 'status',
        );
        if (!res || !res.feasible || !res.fzn) {
            app.witness = null;
            refreshPanel();
            run.output.push({ type: 'status', status: 'UNSATISFIABLE' });
            if (hasVisualisation && visualisation) {
                visualisation.status('UNSATISFIABLE');
            }
            output = output;
            return;
        }
        app.witness = {
            facetValues: res.facetValues,
            chainValues: res.chainValues,
        };
        witnessNote = st && st.track ? describeWitness(st) : '';
        refreshPanel();
        const rendered = await MiniZinc.render({
            ozn: app.ozn,
            solution: res.fzn,
            jsonStream: true,
        });
        if (rendered.solution) {
            run.output.push(rendered.solution);
            output = output;
            if (hasVisualisation && visualisation) {
                const sections = (rendered.solution.sections || [])
                    .filter((s) => s.startsWith('mzn_vis_'))
                    .reduce(
                        (acc, x) => ({
                            ...acc,
                            [x]: rendered.solution.output[x],
                        }),
                        {},
                    );
                visualisation.addSolution(sections, Date.now() - runStart);
            }
        }
    }

    // ---- facet panel handlers (mirror web/main.js) ----
    function currentLabel(index) {
        const f = app.state.facets.find((x) => x.index === index);
        if (f) return f.label;
        const g = app.state.forced.find((x) => x.index === index);
        return g ? g.label : `#${index}`;
    }

    async function withBusy(fn) {
        setBusy(true);
        try {
            await fn();
        } catch (err) {
            app.message = {
                text: String((err && err.message) || err),
                kind: 'error',
            };
        } finally {
            setBusy(false);
            refreshPanel();
        }
    }

    async function afterMutation(stateObj) {
        app.message = null;
        app.state = stateObj;
        app.weights = null;
        app.redirect = null;
        refreshPanel();
        await refreshSolution();
    }

    // Report an engine error in the panel; returns whether there was one.
    function failed(res) {
        if (res && res.error) {
            app.message = { text: res.error, kind: 'error' };
            return true;
        }
        return false;
    }

    const handlers = {
        onAssert: (index, value) =>
            withBusy(async () => {
                const res = await app.client.assert(index, value);
                if (!failed(res)) await afterMutation(res.state);
            }),
        onAssertChain: (label, le, threshold) =>
            withBusy(async () => {
                const res = await app.client.assertChain(label, le, threshold);
                if (!failed(res)) await afterMutation(res.state);
            }),
        // Drop an active step: appends a drop step to the track.
        onDrop: (step) =>
            withBusy(async () => {
                const res = await app.client.drop(step);
                if (!failed(res)) await afterMutation(res.state);
            }),
        // View the state after the first `at` steps (read-only unless at the end).
        onRollback: (at) =>
            withBusy(async () => {
                const end = at >= app.state.length;
                const res = await app.client.list(end ? null : at);
                if (failed(res)) return;
                await afterMutation(res);
            }),
        // Drop all steps after the first `length` (the rolled-back point).
        onTruncate: (length) =>
            withBusy(async () => {
                const res = await app.client.truncate(length);
                if (!failed(res)) await afterMutation(res.state);
            }),
        onWithdraw: () =>
            withBusy(async () => {
                const res = await app.client.withdraw();
                if (!failed(res)) await afterMutation(res.state);
            }),
        onReset: () =>
            withBusy(async () => {
                const res = await app.client.reset();
                await afterMutation(res.state);
            }),
        // Find the minimal sets of steps to drop so the literal becomes possible.
        onRedirections: (index, value) =>
            withBusy(async () => {
                app.redirect = { index, value, loading: true };
                refreshPanel();
                const res = await app.client.redirections(index, value);
                app.redirect =
                    res && res.error
                        ? { index, value, error: res.error }
                        : { index, value, result: res };
            }),
        onRedirect: (drops, index, value) =>
            withBusy(async () => {
                const res = await app.client.redirect(drops, index, value);
                if (!failed(res)) await afterMutation(res.state);
            }),
        onCancelRedirect: () => {
            app.redirect = null;
            refreshPanel();
        },
        onComputeWeights: () =>
            withBusy(async () => {
                app.weighing = true;
                refreshPanel();
                const res = await app.client.weights();
                app.weighing = false;
                if (res && res.error) {
                    app.message = { text: res.error, kind: 'error' };
                    app.weights = null;
                    return;
                }
                app.weights =
                    res && res.facets
                        ? new Map(res.facets.map((f) => [f.index, f]))
                        : null;
            }),
    };

    function visReSolve() {
        // The interactive re-solve from a visualisation is driven by the facet
        // engine here, so just refresh the current witness.
        refreshSolution();
    }

    async function loadExample(i) {
        if (!ready || busy) return;
        exampleIndex = i;
        chosenTab = null;
        openProject(examples[i]);
        await tick(); // let the editor remount with the new document
        run();
    }
</script>

<div class="mzn-playground">
  <div class="mzn-playground-wrapper facet-playground">
    <nav class="navbar is-light">
        <div class="navbar-brand">
            <div class="navbar-item">
                <strong>Huub Facet Playground</strong>
            </div>
            <div class="navbar-item">
                <button
                    class="button is-primary"
                    class:is-loading={busy}
                    on:click={run}
                    disabled={!ready || busy}
                    title="Flatten and analyse the model's facets"
                >
                    <span class="icon"><Fa icon={faPlay} /></span>
                    <span>Run</span>
                </button>
            </div>
            {#if examples.length > 1}
                <div class="navbar-item">
                    <div class="select is-small">
                        <select
                            value={exampleIndex}
                            on:change={(e) =>
                                loadExample(Number(e.target.value))}
                            disabled={!ready || busy}
                            title="Load an example model"
                        >
                            {#each examples as ex, i}
                                <option value={i}>{ex.name}</option>
                            {/each}
                        </select>
                    </div>
                </div>
            {/if}
            {#if !ready}
                <div class="navbar-item has-text-grey">Loading MiniZinc…</div>
            {/if}
        </div>
    </nav>

    <div class="grow">
        <SplitPanel
            direction="horizontal"
            bind:split={splitMain}
            showPanels="all"
        >
            <!-- Left column: editor (top) over output/visualisation (bottom) -->
            <div class="pane-stack" slot="panelA">
                <SplitPanel
                    direction="vertical"
                    bind:split={splitLeft}
                    showPanels="all"
                >
                    <!-- Editor + tabs -->
                    <div class="pane-stack" slot="panelA">
                        <div class="tabbar">
                            <Tabs
                                {files}
                                {currentIndex}
                                readonly={false}
                                on:selectTab={(e) => selectTab(e.detail.index)}
                                on:newFile={() => (newFileRequested = true)}
                                on:rename={rename}
                                on:close={(e) => closeFile(e.detail.index)}
                                on:reorder={(e) =>
                                    reorder(e.detail.src, e.detail.dest)}
                                on:manageFiles={() => (managingFiles = true)}
                            />
                        </div>
                        <div class="grow">
                            {#if state}
                                <Editor {state} bind:this={editor} />
                            {/if}
                        </div>
                    </div>

                    <!-- Output / visualisation -->
                    <div class="pane-stack" slot="panelB">
                        <div class="tabbar">
                            <div class="tabs is-boxed is-small">
                                <ul>
                                    <li class:is-active={activeTab === 'output'}>
                                        <!-- svelte-ignore a11y-invalid-attribute a11y-missing-attribute -->
                                        <a on:click={() => showPane('output')}
                                            >Output</a
                                        >
                                    </li>
                                    {#if hasVisualisation}
                                        <li
                                            class:is-active={activeTab ===
                                                'visualisation'}
                                        >
                                            <!-- svelte-ignore a11y-invalid-attribute a11y-missing-attribute -->
                                            <a
                                                on:click={() =>
                                                    showPane('visualisation')}
                                                >Visualisation</a
                                            >
                                        </li>
                                    {/if}
                                </ul>
                            </div>
                        </div>
                        <div class="grow tab-host">
                            <div
                                class="tab-window"
                                class:visible={activeTab === 'output'}
                            >
                                <Output
                                    {output}
                                    on:clear={() => (output = [])}
                                />
                            </div>
                            <div
                                class="tab-window"
                                class:visible={activeTab === 'visualisation'}
                            >
                                <Visualisation
                                    bind:this={visualisation}
                                    {files}
                                    single={true}
                                    on:solve={visReSolve}
                                >
                                    <span slot="caption" class="witness-caption">
                                        <strong>Example solution</strong>
                                        <span class="witness-note">{witnessNote}</span>
                                        <button
                                            class="button is-small is-white another"
                                            title="Show a different example solution. The track stays the same: the new example satisfies the same steps but resolves some open property the other way."
                                            disabled={busy}
                                            on:click={() =>
                                                withBusy(() => refreshSolution(true))}
                                        >
                                            <span class="icon"><Fa icon={faRotateRight} /></span>
                                        </button>
                                    </span>
                                </Visualisation>
                            </div>
                        </div>
                    </div>
                </SplitPanel>
            </div>

            <!-- Right column: facet explorer -->
            <div class="pane-stack" slot="panelB">
                <div class="tabbar">
                    <div class="tabs is-boxed is-small">
                        <ul>
                            <li class="is-active">
                                <!-- svelte-ignore a11y-invalid-attribute a11y-missing-attribute -->
                                <a>Facets</a>
                            </li>
                        </ul>
                    </div>
                </div>
                <div class="grow tab-host">
                    {#if !booted}
                        <div class="empty-hint">
                            Press <strong>Run</strong> to flatten the model and explore
                            its facets.
                        </div>
                    {/if}
                    <FacetPanel bind:this={facetPanel} {app} {handlers} />
                </div>
            </div>
        </SplitPanel>
    </div>

    <NewFileModal
        active={newFileRequested}
        on:cancel={() => (newFileRequested = false)}
        on:new={(e) => newFile(e.detail.type)}
        on:open={(e) => importFiles(e.detail.files)}
    />

    <ManageFilesModal
        active={managingFiles}
        {files}
        on:close={() => (managingFiles = false)}
        on:delete={(e) => closeFile(e.detail.index)}
        on:modifyFile={(e) => modifyFile(e.detail.index, e.detail.options)}
        on:newFile={() => (newFileRequested = true)}
    />
  </div>
</div>

<style>
    .witness-note {
        color: #6b7280;
    }
    .witness-caption {
        display: flex;
        align-items: center;
        gap: 0.5rem;
        width: 100%;
    }
    .witness-caption .another {
        margin-left: auto;
    }
    .mzn-playground,
    .mzn-playground-wrapper {
        height: 100%;
    }
    .facet-playground {
        display: flex;
        flex-direction: column;
        height: 100%;
    }
    .facet-playground > .grow {
        flex: 1 1 0;
        overflow: hidden;
    }
    .pane-stack {
        display: flex;
        flex-direction: column;
        height: 100%;
    }
    .pane-stack > .grow {
        flex: 1 1 0;
        overflow: hidden;
    }
    .tabbar {
        flex: 0 0 auto;
    }
    .tab-host {
        position: relative;
    }
    .tab-window {
        display: none;
        height: 100%;
        overflow: auto;
    }
    .tab-window.visible {
        display: block;
    }
    .empty-hint {
        padding: 1rem;
        color: #6b7280;
    }
</style>
