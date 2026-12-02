"""The picture the 2004 game ends a battle with: `ig_victory_defeat`, VICTORY
in its upper half and DEFEAT in its lower, from the copy's shared archive (the
language the tools read, tools/zero_language.py), written to
common/end/ig_victory_defeat.png.

The step that prepares what every side shares writes it
(tools/extract.py extract_common). Content prepared before it did gets it from
this tool run by itself (tools/prepare.py --additions), which reads one archive
and writes one picture. It is only drawn: it is not part of the content
fingerprint, and the game shows the result in words while it is not there.
"""

from pathlib import Path
from uuid import uuid4

import zero_language
from zero_paths import GAME, PUBLIC, read_archive
from zero_retry import replace
from zero_texture import decode_texture, write_png
from ucfb import child, chunks, cstr_at, iter_archives

NAME = "ig_victory_defeat"
FILE = f"common/end/{NAME}.png"


def end_picture(data):
    """(width, height, rgba) of the end picture in a shared archive's bytes,
    None when it holds none that can be read."""
    for start, end in iter_archives(data):
        for tag, body, stop in chunks(data, start, end):
            if tag != b"tex_":
                continue
            name = child(data, body, stop, b"NAME")
            if not name or cstr_at(data, *name).lower() != NAME:
                continue
            parsed = decode_texture(data, body, stop)
            if parsed and parsed[1]:
                return parsed[1]
    return None


def write_end_picture(data, public):
    """Writes the picture of a shared archive's bytes into the content folder
    `public`, whole or not at all; False when the archive has none."""
    picture = end_picture(data)
    if picture is None:
        print("  end of battle: no picture in this copy's shared archive; the result is shown in words", flush=True)
        return False
    path = Path(public) / FILE
    path.parent.mkdir(parents=True, exist_ok=True)
    part = path.with_name(f".bfe-end-picture-{uuid4().hex}.part")
    try:
        write_png(part, *picture)
        replace(part, path)
    finally:
        part.unlink(missing_ok=True)
    print(f"  end of battle: picture {picture[0]}x{picture[1]}", flush=True)
    return True


def main():
    write_end_picture(read_archive(zero_language.common_archive(GAME)), PUBLIC)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
