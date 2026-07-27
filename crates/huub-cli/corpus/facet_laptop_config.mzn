% laptop_config.mzn — facet-exploration proof-of-concept.
include "experimental/facet.mzn";

int: budget     = 2000;
int: base_price =  800;

var bool: gpu;       % discrete GPU   (+600)
var bool: battery;   % large battery  (+150)
var bool: screen4k;  % 4K display     (+400)
var bool: ssd2tb;    % 2 TB SSD       (+300)
var bool: cellular;  % 5G modem       (+200)

var int: price ::output =
    base_price
  + 600 * bool2int(gpu)      + 150 * bool2int(battery)
  + 400 * bool2int(screen4k) + 300 * bool2int(ssd2tb)
  + 200 * bool2int(cellular);

constraint screen4k -> gpu;      % 4K needs the discrete GPU
constraint gpu      -> battery;  % the GPU needs the large battery
constraint price    <= budget;

% Reified "profile" conditions, also facet candidates.
var bool: premium      = gpu /\ screen4k;
var bool: budget_heavy = price >= 1800;

% The names are stable identifiers Huub prefers over the (renameable) FlatZinc
% variable names; the descriptions are human-readable prose shown in the UI.
constraint huub_facet(
    [gpu, battery, screen4k, ssd2tb, cellular, premium, budget_heavy],
    ["gpu", "battery", "screen4k", "ssd2tb", "cellular", "premium", "budget_heavy"],
    ["discrete GPU (+600)", "large battery (+150)", "4K display (+400)",
     "2 TB SSD (+300)", "5G modem (+200)", "discrete GPU and 4K display together",
     "configuration costs at least 1800"]);

solve satisfy;
