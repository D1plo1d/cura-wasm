#!/usr/bin/env python3
"""Takes the order of the settings, and when each of them has a say, from the source of PrusaSlicer's window.

pages.py <PrusaSlicer/src/slic3r/GUI> <to>   writes pages.inc and rules.inc"""
import re, sys
gui, to = sys.argv[1:3]
tab = open(gui + "/Tab.cpp", encoding="utf8").read()

def body(text, name):
    at = text.index(name)
    start = text.index("{", at)
    depth, i = 0, start
    while True:
        depth += {"{": 1, "}": -1}.get(text[i], 0)
        i += 1
        if not depth:
            return text[start + 1:i - 1]

seen, out = set(), []
for name, prefix in (("void TabPrint::build()", ""), ("void TabFilament::add_filament_overrides_page()", ""), ("void TabFilament::build()", ""),
                     ("void TabPrinter::build_fff()", ""), ("PageShp TabPrinter::build_kinematics_page()", ""), ("void TabPrinter::build_extruder_pages(", "")):
    if name not in tab:
        continue
    page = group = ""
    kind = "print" if "TabPrint::" in name else "filament" if "Filament" in name else "printer"
    for m in re.finditer(r'add_options_page\((?:L\()?"([^"]+)"|new_optgroup\(L\("([^"]+)"\)|(?:append_single_option_line|get_option|append_option)\("([a-z0-9_]+)"', body(tab, name)):
        if m[1]: page = m[1]
        elif m[2]: group = m[2]
        elif m[3] not in seen:
            seen.add(m[3])
            page = page or ("Extruder" if "extruder" in name else "Machine limits" if "kinematics" in name else "General")
            out.append((kind, page, group, m[3]))
if len(out) < 250:
    sys.exit(f"Only {len(out)} settings were found: the window's source has changed.")
open(to + "/pages.inc", "w").write("".join('{"%s", "%s", "%s", "%s"},\n' % o for o in out))
rules = body(open(gui + "/ConfigManipulation.cpp", encoding="utf8").read(), "void ConfigManipulation::toggle_print_fff_options(")
open(to + "/rules.inc", "w").write(rules)
print(len(out), "settings")
