#!/usr/bin/env python3
"""Offline structural checks, not a substitute for cargo compile/tests."""
from pathlib import Path
import json, sys, tomllib
ROOT=Path(__file__).resolve().parents[1]
errors=[]
required=['Cargo.toml','rust-toolchain.toml','AGENTS.md','docs/PRODUCT.md',
    'docs/SECURITY.md','docs/ARCHITECTURE.md','docs/TASKS.md',
    'apps/desktop/src/main.rs','apps/cli/src/main.rs',
    'crates/domain/src/lib.rs','crates/journal/src/lib.rs','crates/rclone-adapter/src/lib.rs']
for f in required:
    if not (ROOT/f).exists(): errors.append('missing: '+f)
workspace=tomllib.loads((ROOT/'Cargo.toml').read_text())
for member in workspace['workspace']['members']:
    if not (ROOT/member/'Cargo.toml').exists(): errors.append('missing cargo member '+member)
for member in workspace['workspace']['members']:
    cargo=tomllib.loads((ROOT/member/'Cargo.toml').read_text())
    for key in ('name',):
        if key not in cargo['package']: errors.append('missing '+key+' in '+member)
desktop=(ROOT/'apps/desktop/src/main.rs').read_text()
if 'gpui_kit::*' not in desktop or 'open_window(' not in desktop:
    errors.append('GPUI Kit window bootstrap missing')
# Domain docs may mention rclone; imports are the forbidden coupling.
if 'use rclone' in (ROOT/'crates/domain/src/lib.rs').read_text():
    errors.append('domain depends on rclone')
# The journal crate is local, durable storage: no UI toolkit, no rclone coupling.
journal_cargo=tomllib.loads((ROOT/'crates/journal/Cargo.toml').read_text())
for dep in journal_cargo.get('dependencies', {}):
    if dep in ('gpui-kit','gpui','olyvo-rclone'):
        errors.append('journal crate must not depend on '+dep)
journal=(ROOT/'crates/journal/src/lib.rs').read_text()
for forbidden in ('use gpui', 'use olyvo_rclone'):
    if forbidden in journal: errors.append('journal crate imports '+forbidden)
adapter=(ROOT/'crates/rclone-adapter/src/lib.rs').read_text()
for unsafe_cmd in ('["sync"', '["delete"', '["purge"', 'sh -c', 'cmd /c'):
    if unsafe_cmd in adapter: errors.append('unsafe command in adapter: '+unsafe_cmd)
json.loads((ROOT/'fixtures/rclone-lsjson.sample.json').read_text())
version=tomllib.loads((ROOT/'apps/desktop/Cargo.toml').read_text())['dependencies']['gpui-kit']
if version != '=0.9.0': errors.append('GPUI Kit expected =0.9.0')
print('Scaffold checks:', 'FAILED' if errors else 'PASS')
for err in errors: print(' -',err)
print('Note: no rustc/cargo compilation performed by this script.')
sys.exit(1 if errors else 0)
