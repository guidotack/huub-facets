// Starter models for the facet playground. Each is a self-contained MiniZinc
// project demonstrating a facade of the facet workflow.

import fleetModel from './examples/fleet/fleet.mzn?raw';
import fleetVis from './examples/fleet/fleet-vis.html?raw';
import vrpModel from './examples/vrp/vrp.mzn?raw';
import vrpData from './examples/vrp/vrp_data.dzn?raw';
import vrpMap from './examples/vrp/vrp-map.html?raw';

const LAPTOP = `% Laptop configuration — Boolean facets + a line visualisation.
%
% A facet is a "brave" property: true in some solution and false in another.
% Asserting one (or its negation) prunes the space; the panel shows which other
% facets become forced, how restrictive each is (weights), and a witness.
include "experimental/facet.mzn";
include "ide/vis.mzn";

int: budget     = 2000;
int: base_price =  800;

var bool: gpu      ::facet("gpu", "discrete GPU (+600)");
var bool: battery  ::facet("battery", "large battery (+150)");
var bool: screen4k ::facet("screen4k", "4K display (+400)");
var bool: ssd2tb   ::facet("ssd2tb", "2 TB SSD (+300)");
var bool: cellular ::facet("cellular", "5G modem (+200)");

var int: price ::output =
    base_price
  + 600 * bool2int(gpu)      + 150 * bool2int(battery)
  + 400 * bool2int(screen4k) + 300 * bool2int(ssd2tb)
  + 200 * bool2int(cellular);

constraint screen4k -> gpu;      % 4K needs the discrete GPU
constraint gpu      -> battery;  % the GPU needs the large battery
constraint price    <= budget;

var bool: premium ::facet("premium", "discrete GPU and 4K display together") =
    gpu /\\ screen4k;

output ["price = \\(price)\\n"];
output vis_line(price, "price");

solve satisfy;
`;

const SOFT_ALLDIFF = `% Softening a hard constraint into a facet *chain*.
%
% Three variables over a two-value domain cannot be all-different, so a hard
% all_different is infeasible. Soften it into a violation count (colliding
% pairs, 0 = all-different) and annotate the count with ::facet: the tool builds
% the threshold ladder "viol <= i" and reports how far the constraint must be
% relaxed before each threshold becomes a facet. Use the "What it costs" pane to
% tighten or loosen the bound.
include "experimental/facet.mzn";

function var int: soft_alldiff(array[int] of var int: x) =
    sum (i, j in index_set(x) where i < j) (bool2int(x[i] = x[j]));

array[1..3] of var 1..2: x ::output;
var 0..3: viol ::facet("viol", "colliding pairs (0 = all-different)") =
    soft_alldiff(x);

output ["x = \\(x)\\nviolations = \\(viol)\\n"];

solve satisfy;
`;

export const EXAMPLES = [
    {
        name: 'Running example (paper)',
        files: [
            { name: 'fleet.mzn', contents: fleetModel },
            { name: 'fleet-vis.html', contents: fleetVis },
        ],
    },
    {
        name: 'Laptop configuration',
        files: [{ name: 'config.mzn', contents: LAPTOP }],
    },
    {
        name: 'Soft all-different (chain)',
        files: [{ name: 'soft_alldiff.mzn', contents: SOFT_ALLDIFF }],
    },
    {
        name: 'Vehicle routing (map)',
        files: [
            { name: 'vrp.mzn', contents: vrpModel },
            { name: 'vrp_data.dzn', contents: vrpData },
            { name: 'vrp-map.html', contents: vrpMap },
        ],
    },
];
