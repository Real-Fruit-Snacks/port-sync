"""Pair the product illustration with both RFS landscape variants."""
import os
import re
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
BRAND = Path(os.environ.get("RFS_BRAND_DIR", REPO.parent / "rfs-brand"))
ASSETS = REPO / "docs" / "assets"


def main():
    scene = (ASSETS / "transfer.svg").read_text(encoding="utf-8")
    foreground = scene.split("</title>", 1)[1].rsplit("</svg>", 1)[0]
    for mode, suffix in (("dark", ""), ("light", "-light")):
        source = BRAND / "docs" / "assets" / f"cover-art{suffix}.svg"
        target = ASSETS / f"landscape-{mode}.svg"
        # The flock flies between the viewer and the light. Retain its original
        # scale, centering the flock along the beam and clear of the arrow.
        landscape = source.read_text(encoding="utf-8").rstrip()
        frame = re.search(r'<g transform="[^"]+">', landscape)
        birds = re.search(r'<g class="birds"[^>]*>.*?</g>', landscape, re.DOTALL)
        if not frame or not birds:
            raise ValueError(f"Check the landscape and bird layers in {source.name}")
        sky = landscape[:birds.start()] + landscape[birds.end():]
        flight = '<g transform="translate(-32 8)">' + frame.group() + birds.group() + "</g></g>"
        target.write_text(
            "\n".join((sky, foreground, flight)),
            encoding="utf-8", newline="\n",
        )
        print(f"[ok] Wrote {target.name}")


if __name__ == "__main__":
    main()
