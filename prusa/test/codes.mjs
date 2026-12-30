// Start codes and the like, those of all printers and made up ones, right and wrong. For a program built with -DCOMPARE=ON, which runs
// each with Rust and with the C++, and says where they differ:
//   node prusa/test/codes.mjs <prusa-cli> <prusa data> <folder> [from-to]
import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { dice } from "./cases.mjs";
const [program, data, to] = process.argv.slice(2, 5).map((p) => resolve(p)), [from, last] = (process.argv[5] || "1-2000").split("-").map(Number);
mkdirSync(to, { recursive: true });

const known = new Set();
for (const f of readdirSync(`${data}/printers`)) {
    const p = JSON.parse(readFileSync(`${data}/printers/${f}`, "utf8"));
    for (const one of [...p.variants, ...p.prints, ...p.filaments]) for (const [k, v] of Object.entries(one.config || {})) if (/gcode$/.test(k) && v) {
        for (const part of v.startsWith('"') ? v.slice(1, -1).split('";"') : [v]) known.add(part.replace(/\\(.)/g, (_, c) => (c === "n" ? "\n" : c === "r" ? "\r" : c)));
    }
}
const own = [
    "a {1+2*3} b", "{1/2} {1.0/2} {7%3} {-7%3} {7.5%2}", "{if 1<2}yes{else}no{endif}", "{if false}{foo}{elsif layer_num==7}seven{endif}", "[layer_z] [layer_num]", "[temps]", "[temps_1] [temps_7]", "[temperature[layer_num]]",
    "[first_layer_temperature_0]", "[nope]", "{nope}", "{temps}", "{temps[1]} {temps[9]}", "{temps[-1]}", "{local a=(1,2,3); a[1]}{local b=a}{size(b)}", "{global g=5}{g+1}", "{position[2]=position[2]+1.5}{position[2]}", "{layer_num=3}",
    "{layer_z*2==3.3}", '{"a"+1.50+true}', '{"q\\"\\n\\\\"}', '{"x"=="x"} {"a"<"b"} {1=="1"}', "{min(1,2.5)} {max(3,2)} {min(2,1)}", "{int(2.7)} {round(2.5)} {round(-2.5)} {int(-3.9)}", "{digits(3.14159,8,2)}|{zdigits(5,4)}|{digits(-7,5)}|{zdigits(-2.5,8,3)}",
    '{one_of("PLA", "PETG", "PLA")}', '{one_of(input_filename, /a.*/)} {one_of(input_filename, ~"b.*", "c")}', '{input_filename=~/.*stl/} {input_filename!~/.*obj$/}', "{interpolate_table(1.5, (0,0), (1,10), (2,30))}", "{interpolate_table(5, (0,0), (1,10))}", "{interpolate_table(0.5, (1,0), (0,10))}",
    "{is_nil(temps[1])} {is_nil(idle_temperature[0])}", "{idle_temperature[0]}", "{empty(temps)} {size(temps)}", "{perimeter_extrusion_width} {first_layer_extrusion_width} {extrusion_width}", "{external_perimeter_speed} {small_perimeter_speed} {first_layer_speed}",
    "{fill_density} [fill_density] {fill_pattern} [fill_pattern]", "{start_gcode}", "[start_gcode]", "{bed_shape[1]} {hull[1]} [hull_1]", "{scale[0]} [scale]", "{1 2}", "{", "}", "[", "a { b", "{1", "{(1+2}", "{if 1}a{endif}", "{if true}a", "{if true}a{else}b",
    "{if true then local x=3; x+1 else 5 endif}", "{if false then local x = layer_num + 1; endif}", "{local v=repeat(3, 1.5)}{v[2]}", "{local v=()}", '{local v=(1,true)}', '{local v=(1,"a",2.5); v[2]}', "{local v=(1,2)}{v=(3,4,5)}{v[2]}", "{local v=1}{v=2.7}{v}", "{true?1:2} {false?nope:2}",
    "{true ? layer_num : 4 + 1}", "{1<>2}", "{1!=2 and not false or false}", "{!true || true && false}", "{(layer_num)}", "{+3} {- 4} {--4}", "ünï {1} é", "{é}", '{"é"}', "{1.}{.5}{1e2}{1.5e-1}{2e}", "{99999999999}", "{2147483647+1}", "{1/0}", "{1%0}", '{"a"-1}', "{true+1}", "{layer_num>1.5}", "{'a'}",
    "{temps}", "{local x=temps}{x[0]}", "{e_retracted=(1,2)}{e_retracted[1]}", "{position=temps}", "{nozzle_diameter[0]*1.0}", "{global a=1; global a=2; a}", "{local layer_num=1}", "{local position=1}", "{ ;; }", "{1;;2;}", "{if layer_num==7}\n{layer_z}\n{endif}\nx", "\n\n{1+\n nope}", "[temps_x]", "[layer_num_1]",
    "{retract_length[0]>0?retract_length[0]:1}", "{filament_type[0]==\"PLA\"}", "{has_wipe_tower and layer_num>0}", "{print_bed_max[0]-10}", "{printer_notes=~/.*X.*/}", "{one_of(1)}", "{one_of(1, 2)}", "{size(layer_num)}", "{digits(1.5,\"a\")}", "{min(true,1)}", "{int(true)}", "{not 1}", "{-true}",
];
/** Something that could be a code, or nearly */
function made(d) {
    const deep = (n) => {
        const e = () => deep(n - 1), s = d.of([" ", "", ""]);
        if (n <= 0 || d.odds(0.25)) return d.of(["1", "2.5", "0", "-3", "7", "0.1", "true", "false", '"ab"', '"1"', "layer_num", "layer_z", "temps[1]", "temps", "position[0]", "nozzle_diameter[0]", "fill_density", "input_filename", "layer_height", "filament_type[0]", "e_retracted[1]", "num_objects", "first_layer_height", "x", "g", "v[1]", "fill_pattern", "idle_temperature[0]", "temperature[num_objects]"]);
        return d.of([() => `${e()}${s}${d.of(["+", "-", "*", "/", "%"])}${s}${e()}`, () => `${e()}${s}${d.of(["==", "!=", "<", ">", "<=", ">=", "<>"])}${s}${e()}`, () => `${e()} ${d.of(["and", "or", "&&", "||"])} ${e()}`, () => `(${e()})`, () => `not ${e()}`, () => `-${e()}`,
            () => `${d.of(["min", "max", "digits", "zdigits"])}(${e()},${e()})`, () => `${d.of(["int", "round", "size", "empty", "is_nil"])}(${e()})`, () => `${e()}?${e()}:${e()}`, () => `${e()}${d.of(["=~", "!~"])}/${d.of(["a.*", "[0-9]+", "(b|ab)", ".*\\.stl"])}/`,
            () => `one_of(${e()}, ${e()}, ~${e()}, /a.?/)`, () => `interpolate_table(${e()}, (0,1), (${e()},2), (9,${e()}))`, () => `digits(${e()},${d.of([1, 6])},${d.of([0, 3])})`])();
    };
    const statement = () => d.of([() => deep(3), () => deep(2), () => `local x=${deep(2)}`, () => `global g=${deep(2)}`, () => `local v=(${deep(1)},${deep(1)})`, () => `v=(${deep(1)})`, () => `x=${deep(2)}`, () => `position[${d.of([0, 1, 2, 3])}]=${deep(2)}`, () => `local v=repeat(${d.of([0, 2, 3])},${deep(1)})`, () => `local v=temps`, () => `e_retracted=${d.of(["position", "temps", "(1,2)"])}`])();
    const text = (n) => {
        if (n <= 0) return d.of(["G1 X1\n", " ; é ", "M104 S[temperature] ", "[layer_z]", "\n", "[temps_1]"]);
        return d.of([() => `{${statement()}}`, () => `{${statement()};${statement()}}`, () => `{if ${deep(2)}}${text(n - 1)}{endif}`, () => `{if ${deep(2)}}${text(n - 1)}{elsif ${deep(2)}}${text(n - 1)}{else}${text(n - 1)}{endif}`, () => `{if ${deep(2)} then ${statement()}; else ${statement()} endif}`, () => text(0), () => text(n - 1) + text(n - 1)])();
    };
    let t = text(2);
    // The original crashes on a table with nothing in it.
    if (d.odds(0.15) && !t.includes("interpolate")) { const i = Math.floor(d.next() * t.length); t = t.slice(0, i) + d.of(["", "", "{", "}", ")", "é", ";", " "]) + t.slice(i + 1); }
    return t;
}
const settings = [{}, { extrusion_width: "0.5", perimeter_extrusion_width: "0", first_layer_extrusion_width: "120%", external_perimeter_speed: "30", small_perimeter_speed: "50%" }, { nozzle_diameter: "0.6,0.4", temperature: "210,220,230", extrusion_width: "110%", support_material_extrusion_width: "0", start_gcode: "G28\\nM1", infill_extrusion_width: "0" }];
const groups = [[...known, ...own].flatMap((c) => [c]).reduce((out, c, i) => { (out[i % 40] ??= []).push(c); return out; }, [])].flat().map((codes, i) => ({ settings: settings[i % 3], nozzle: i % 2, codes }));
for (const s of settings) groups.push({ settings: s, nozzle: 1, codes: own });
for (let seed = from; seed <= last; seed++) { const d = dice(seed); groups.push({ settings: settings[seed % 3], nozzle: seed % 2, codes: Array.from({ length: 5 }, () => made(d)) }); }
writeFileSync(`${to}/codes.json`, JSON.stringify(groups));
const r = spawnSync(program, ["codes", `${to}/codes.json`], { encoding: "utf8", maxBuffer: 1 << 29 }), bad = r.stderr.split("code: something else\n").length - 1;
for (const part of r.stderr.split("code: something else\n").slice(1, 1 + Number(process.env.MOST || 12))) console.log(part.length > 900 ? `${part.slice(0, 200)}\n...${part.slice(-700)}` : part);
if (r.status) console.log(r.stderr.slice(-600));
console.log(`${known.size} of printers. ${r.stdout.trim()}, ${bad} differ${r.signal ? ` ${r.signal}` : ""}`);
process.exit(bad || r.status ? 1 : 0);
