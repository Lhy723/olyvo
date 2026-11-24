# App icon (placeholder)

`icon.svg` is a **placeholder**: the final mark, colours and typography need a
human decision (see the V3 guide, V3-3B). Replace the SVG, then rebuild:

```bash
./assets/icon/build_icns.sh      # writes assets/icon/AppIcon.icns
scripts/package_macos.sh         # picks the .icns up automatically
```

`build_icns.sh` uses only macOS system tools (`sips`, `iconutil`): no network,
no extra dependency, and the intermediate iconset is removed on exit.
