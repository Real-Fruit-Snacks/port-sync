# Port Sync design

The Windows app, project page and repository artwork share the two arrows from the [RFS identity manual](https://real-fruit-snacks.github.io/rfs-brand/#app-icons). The orange arrow represents the forwarded port. The steel arrow represents the value read back from qBittorrent.

## Windows

`src/tray/panel.rs` manages the modeless status window. It receives snapshots of the existing worker. `panel/view.rs` maps each result to short text, a next action and an accessible summary. `panel/paint.rs` draws the summary and native controls. Closing the window leaves the tray worker active.

Keep a fixed slot for the setup prompt beside the AI switch. The status area measures wrapped hints with the embedded font. When the adapter names would overflow, it points to the log and keeps both names in the screen reader summary.

The default is dark. Light mode is selectable for the session. Windows contrast themes override both palettes and hide the decorative landscape. The two port readings, the window title and action names carry the meaning independently of color. The embedded fonts are private to the process. No fonts are installed on the PC.

| State | Vector | Windows resource |
| --- | --- | --- |
| In sync | `docs/icon.svg` | `assets/app.ico` |
| Waiting | `docs/assets/waiting.svg` | `assets/waiting.ico` |
| Needs attention | `docs/assets/attention.svg` | `assets/attention.ico` |

Every resource includes 16, 20, 24, 32, 40, 48, 64, 128 and 256 px frames. Check the tray at normal size, in both taskbar themes, in contrast mode and after moving the status window between displays.

## Rebuild the assets

The following commands assume a sibling checkout of `Real-Fruit-Snacks/rfs-brand` v3.3.2. Use the brand kit’s Python dependencies for rendering. Run the font step with the versions pinned in `docs/art/requirements.txt`.

```powershell
python docs/art/build-fonts.py
python ../rfs-brand/tools/make-app-icon.py --svg docs/icon.svg --out docs --favicon-pngs --desktop-ico assets/app.ico
python tools/cover.py
python ../rfs-brand/tools/make-cover.py docs/assets/cover.toml --out docs/assets
```

For each alternate tray state, run the icon generator with its source, a temporary output directory and the matching `--desktop-ico` path. Only the primary icon is used for browser tabs and installed web shortcuts.

The website and both covers use the same `docs/assets/transfer.svg` foreground. `tools/cover.py` builds the two intermediate landscapes. Keep the dark and light SVGs, their matching reduced-motion PNGs and the dark social PNG. The silhouettes sit in front of the sweeping beam so that the wings stay legible. The native status window and the website also share the two Afterglow stills. The website loads them as AVIF, with the PNGs for browsers that cannot. The window embeds JPEG copies from `assets/`, because the PNGs made up half of the program. After changing a PNG in `docs/assets`, write its copies again with Pillow:

```powershell
python -c "from PIL import Image; [(i := Image.open(f'docs/assets/afterglow-{m}-static.png').convert('RGB'), i.save(f'assets/afterglow-{m}.jpg', quality=95, subsampling=0, optimize=True, progressive=True), i.save(f'docs/assets/afterglow-{m}-static.avif', quality=90, subsampling='4:4:4', speed=4)) for m in ('dark', 'light')]"
```

Keep these qualities without chroma subsampling. Lower settings leave blocks in the sky and shift the blues.

## Checks

Test the header, anchored sections and download link in dark and light modes at narrow and wide widths. Check all preview states, replay interruption, reduced motion and command copying with and without clipboard access. The preview runs locally with sample data. It must never contact a Web UI.

[Contribution guide](https://github.com/Real-Fruit-Snacks/port-sync/blob/main/CONTRIBUTING.md) · [Project page](https://real-fruit-snacks.github.io/port-sync/)
