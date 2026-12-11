import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { buildParserFile } from '@lezer/generator';
import path from 'path';
import fs from 'fs';

function lezer() {
    const cache = {};
    return {
        name: 'vite-plugin-lezer',
        enforce: 'pre',
        resolveId(source, importer) {
            if (!source.endsWith('.grammar')) {
                return null;
            }
            return path.join(path.dirname(importer), source);
        },

        async load(id) {
            if (!id.endsWith('.grammar')) {
                return null;
            }
            this.addWatchFile(id);
            if (!cache[id]) {
                cache[id] = (async () => {
                    const code = await fs.promises.readFile(id, 'utf8');
                    return buildParserFile(code, {
                        fileName: id,
                        moduleStyle: 'es',
                        warn: (message) => this.warn(message),
                    });
                })();
            }
            const result = await cache[id];
            return result.parser;
        },

        watchChange(id) {
            if (cache[id]) {
                cache[id] = null;
            }
        },
    };
}

// https://vitejs.dev/config/
// The engine files under public/ (the Huub and MiniZinc workers and their
// WebAssembly modules) keep fixed names across builds, unlike the hashed
// bundles in assets/. Their URLs carry this build ID as a query string, so a
// browser never pairs a new page with an engine it cached from an older build.
const BUILD_ID = process.env.BUILD_ID || String(Date.now());

export default defineConfig(() => ({
    base: process.env.BASE_PATH,
    plugins: [lezer(), svelte()],
    define: {
        __BUILD_ID__: JSON.stringify(BUILD_ID),
    },
}));
