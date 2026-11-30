"""Generates a large, realistic Typst project for preview benchmarks.

usage: gen_bench_doc.py OUT_DIR CHAPTERS SECTIONS_PER_CHAPTER

Writes OUT_DIR/main.typ (outline, numbered headings, header query) that
includes OUT_DIR/chapters/chNN.typ, and OUT_DIR/img/*.jpg (needs ImageMagick).
25 chapters x 10 sections gives ~313 A4 pages.
"""
import os, random, sys

out, n_ch, n_sec = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
rng = random.Random(42)
WORDS = ("lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor "
         "incididunt ut labore et dolore magna aliqua enim ad minim veniam quis nostrud "
         "exercitation ullamco laboris nisi aliquip ex ea commodo consequat duis aute irure "
         "reprehenderit voluptate velit esse cillum fugiat nulla pariatur excepteur sint "
         "occaecat cupidatat non proident sunt culpa qui officia deserunt mollit anim id est").split()

def sentence():
    w = [rng.choice(WORDS) for _ in range(rng.randint(8, 22))]
    if rng.random() < 0.15: w[3] = f"*{w[3]}*"
    if rng.random() < 0.15: w[5] = f"_{w[5]}_"
    if rng.random() < 0.1: w[7] = f"$x_{rng.randint(1,9)}^2$"
    return " ".join(w).capitalize() + "."

def para():
    s = " ".join(sentence() for _ in range(rng.randint(4, 9)))
    if rng.random() < 0.1: s += f"#footnote[{sentence()}]"
    return s

os.makedirs(f"{out}/chapters", exist_ok=True)
os.makedirs(f"{out}/img", exist_ok=True)
for i in range(4):
    os.system(f"magick -size 1200x800 -seed {i} plasma:fractal -quality 85 {out}/img/photo{i}.jpg")

fig = 0
for c in range(1, n_ch + 1):
    parts = [f"= Chapter {c}: {" ".join(rng.choice(WORDS) for _ in range(5)).capitalize()}\n"]
    for s in range(1, n_sec + 1):
        parts.append(f"== Section {c}.{s}\n")
        for _ in range(rng.randint(3, 6)):
            parts.append(para() + "\n")
            r = rng.random()
            if r < 0.12:
                parts.append(f"$ sum_(k=1)^n k^{rng.randint(2,5)} = integral_0^1 f(x) dif x + "
                             f"(alpha + beta)/(gamma - {rng.randint(1,9)}) $ <eq-{c}-{s}-{rng.randint(0,10**6)}>\n")
            elif r < 0.2:
                rows = ", ".join(f"[{rng.choice(WORDS)}], [{rng.randint(0,999)}], [{rng.random():.3f}]" for _ in range(6))
                parts.append(f"#figure(table(columns: 3, table.header[*Name*][*Count*][*Ratio*], {rows}), caption: [{sentence()}])\n")
            elif r < 0.25:
                fig += 1
                parts.append(f'#figure(image("../img/photo{fig % 4}.jpg", width: 70%), caption: [{sentence()}]) <fig-{fig}>\n')
            elif r < 0.32:
                parts.append("".join(f"- {sentence()}\n" for _ in range(rng.randint(3, 6))))
            elif r < 0.36:
                parts.append("```rust\nfn main() {\n    let v: Vec<u32> = (0..10).map(|x| x * x).collect();\n    println!(\"{v:?}\");\n}\n```\n")
        parts.append(f"=== Notes {c}.{s}\n{para()}\n")
    open(f"{out}/chapters/ch{c:02}.typ", "w").write("\n".join(parts))

main = ['''#set document(title: "Benchmark document")
#set page(paper: "a4", numbering: "1", header: context {
  let h = query(selector(heading.where(level: 1)).before(here()))
  if h.len() > 0 { emph(h.last().body) }
})
#set heading(numbering: "1.1")
#set par(justify: true)
#set math.equation(numbering: "(1)")

#outline()
#pagebreak()
''']
for c in range(1, n_ch + 1):
    main.append(f'#include "chapters/ch{c:02}.typ"\n')
main.append("\n= Closing\n" + "\n\n".join(para() for _ in range(5)) + "\n")
open(f"{out}/main.typ", "w").write("".join(main))
print("ok")
