#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""A stand-in for a dark IDE, as HTML, for contrast.py to place labels over.

    python3 ide.py SOURCE.rs vscode|jetbrains [FIRST_LINE] > ide.html

Shows 80 lines of SOURCE.rs from FIRST_LINE, coloured roughly as VS Code's
Dark+ or JetBrains' New UI dark theme would, with a side bar, tabs and a status
bar, on a 2560 × 1440 page. run.sh screenshots it at 100% and 150%.
"""
import html, re, sys
src = open(sys.argv[1]).read().splitlines()
theme = sys.argv[2]
T = {
 'vscode': dict(bg='#1E1E1E', side='#252526', act='#333333', tab='#2D2D2D', tabon='#1E1E1E', status='#007ACC', gutter='#858585', text='#D4D4D4',
   kw='#569CD6', ctl='#C586C0', s='#CE9178', c='#6A9955', fn='#DCDCAA', ty='#4EC9B0', num='#B5CEA8', mac='#4FC1FF', sel='#264F78', side_text='#CCCCCC'),
 'jetbrains': dict(bg='#1E1F22', side='#2B2D30', act='#2B2D30', tab='#2B2D30', tabon='#1E1F22', status='#2B2D30', gutter='#4B5059', text='#BCBEC4',
   kw='#CF8E6D', ctl='#CF8E6D', s='#6AAB73', c='#7A7E85', fn='#56A8F5', ty='#BCBEC4', num='#2AACB8', mac='#B3AE60', sel='#214283', side_text='#DFE1E5'),
}[theme]
KW = r'\b(pub|fn|let|mut|use|mod|struct|enum|impl|for|const|static|type|crate|self|Self|super|where|as|ref|move|unsafe|dyn|trait|true|false)\b'
CTL = r'\b(if|else|match|return|while|loop|in|break|continue)\b'
def hl(line):
    out=[]; i=0
    pat = re.compile(r'(?P<c>//.*$)|(?P<s>"(?:\\.|[^"\\])*")|(?P<kw>'+KW[2:-2]+r')\b|(?P<ctl>'+CTL[2:-2]+r')\b|(?P<num>\b\d[\d_.]*\b)|(?P<mac>\b[a-z_]+!)|(?P<fn>\b[a-z_][a-z0-9_]*(?=\())|(?P<ty>\b[A-Z][A-Za-z0-9_]*)')
    for m in pat.finditer(line):
        out.append(html.escape(line[i:m.start()]))
        k=m.lastgroup; out.append(f'<span style="color:{T[k]}">{html.escape(m.group())}</span>'); i=m.end()
    out.append(html.escape(line[i:])); return ''.join(out)
start=int(sys.argv[3]) if len(sys.argv)>3 else 0
lines=src[start:start+80]
code=''.join(f'<div class="l"><span class="g">{start+n+1}</span>{hl(l) or " "}</div>' for n,l in enumerate(lines))
files=['Cargo.toml','crates','  hootkey','  hootkey-a11y','  hootkey-bench','  hootkey-capture','  hootkey-core','  hootkey-engine','  hootkey-overlay','    src','      lib.rs','      mac.rs','      mock.rs','      win','        gpu.rs','        window.rs','      win.rs','  hootkey-tilecache','  hootkey-vision','docs','  DECISIONS.md','  PLAN.md','scripts','spikes']
side=''.join(f'<div style="padding:2px 12px;white-space:pre;{"background:"+T["sel"] if f.strip()=="win.rs" else ""}">{html.escape(f)}</div>' for f in files)
print(f'''<!doctype html><html><head><meta charset="utf-8"><style>
body{{margin:0;width:2560px;height:1440px;background:{T['bg']};font:13px/19px Menlo,monospace;color:{T['text']};display:grid;grid-template-columns:48px 300px 1fr;grid-template-rows:35px 1fr 22px;overflow:hidden}}
.a{{grid-row:1/3;background:{T['act']}}} .s{{grid-row:1/3;background:{T['side']};color:{T['side_text']};font:13px/22px -apple-system,sans-serif;padding-top:8px}}
.t{{background:{T['tab']};display:flex}} .t div{{padding:8px 16px;font:13px -apple-system,sans-serif;color:#969696}} .t .on{{background:{T['tabon']};color:#fff}}
.e{{padding:6px 0;white-space:pre}} .g{{display:inline-block;width:64px;text-align:right;padding-right:24px;color:{T['gutter']}}}
.st{{grid-column:1/4;background:{T['status']};color:#fff;font:12px/22px -apple-system,sans-serif;padding-left:12px}}
</style></head><body><div class="a"></div><div class="s">{side}</div>
<div class="t"><div>lib.rs</div><div class="on">win.rs</div><div>gpu.rs</div><div>DECISIONS.md</div></div>
<div class="e">{code}</div><div class="st">main  ⊗ 0  ⚠ 0   Ln 412, Col 9   Spaces: 4   UTF-8   Rust</div></body></html>''')
