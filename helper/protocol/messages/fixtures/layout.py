#!/usr/bin/env python3
"""Emit both typed fixtures from the recorded mux preorder export; see layout.md."""
import argparse
import json
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument('source', type=Path)
p.add_argument('language', choices=('rust', 'swift'))
a = p.parse_args()
nodes = json.loads(a.source.read_text())['nodes']
slots = 1
for index, node in enumerate(nodes):
    assert slots > 0, 'one complete preorder tree'
    slots += node['children'] - 1
    assert node['children'] == (0 if 'pane' in node['cell'] else 2), 'known cell arity'
    assert (node['weight'] is None) == (index == 0), 'exact source-known incoming weights'
assert slots == 0 and len(nodes) == 79
assert len({n['cell']['pane']['pane'] for n in nodes if 'pane' in n['cell']}) == 40
print('// Generated from tmux-40.json by layout.py; do not edit.')
print('fn layout() -> Tiling {\n    Tiling { nodes:vec![' if a.language == 'rust' else 'import DispatchWire\n\nenum LayoutFixture {\n    static var layout: Wire.Tiling {\n        Wire.Tiling(nodes:[')
for node in nodes:
    x, y, cols, rows = (node['rect'][k] for k in ('x','y','cols','rows'))
    cell, children, weight = node['cell'], node['children'], node['weight']
    if a.language == 'rust':
        weight = 'None' if weight is None else f'Some({weight})'
        if 'pane' in cell:
            cell = f"LayoutCell::Pane(LayoutCellPane {{ pane:{cell['pane']['pane']} }})"
        else:
            axis, id = cell['split']['axis'], cell['split']['id']
            id = 'None' if id is None else f'Some({id})'
            cell = f"LayoutCell::Split(LayoutCellSplit {{ axis:Axis::{axis.upper()},id:{id} }})"
        print(f'        LayoutNode {{ rect:Rect {{ x:{x},y:{y},cols:{cols},rows:{rows} }},cell:{cell},children:{children},weight:{weight} }},')
    else:
        weight = 'nil' if weight is None else str(weight)
        if 'pane' in cell:
            cell = f".pane(Wire.LayoutCellPane(pane:{cell['pane']['pane']}))"
        else:
            axis, id = cell['split']['axis'], cell['split']['id']
            id = 'nil' if id is None else str(id)
            cell = f".split(Wire.LayoutCellSplit(axis:.{axis},id:{id}))"
        print(f'            Wire.LayoutNode(rect:Wire.Rect(x:{x},y:{y},cols:{cols},rows:{rows}),cell:{cell},children:{children},weight:{weight}),')
print('    ] }\n}' if a.language == 'rust' else '        ])\n    }\n}')
