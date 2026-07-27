import './style.scss';
import './app.scss';
import FacetApp from './FacetApp.svelte';
import { EXAMPLES } from './examples.js';
import { mount } from 'svelte';

const app = mount(FacetApp, {
    target: document.getElementById('app'),
    props: { project: EXAMPLES[0], examples: EXAMPLES },
});

export default app;
