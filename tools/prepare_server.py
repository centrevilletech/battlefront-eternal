"""Prepare the dedicated server's owned games, or check its existing game data."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

from zero_family import PROFILES, SWBF1, SWBF2
from zero_paths import child


TOOLS = Path(__file__).resolve().parent


def installed_family(root):
    data = child(root, "GameData")
    if data is None:
        return None
    for family in (SWBF2, SWBF1):
        if child(data, PROFILES[family].program_name):
            return family
    # A server copy may omit the Windows program. The second game has its own
    # ingame archive; both games ship the mission archive.
    if child(data, "data", "_lvl_pc", "ingame.lvl"):
        return SWBF2
    if child(data, "data", "_lvl_pc", "mission.lvl"):
        return SWBF1
    return None


def owned_games(retail):
    root = retail.resolve()
    candidates = [root]
    if not installed_family(root):
        candidates.extend(sorted(p for p in root.iterdir() if p.is_dir()))
    else:
        candidates.extend(root / name for name in PROFILES if (root / name).is_dir())
    games = {}
    for candidate in candidates:
        family = installed_family(candidate)
        if family:
            if family in games and candidate.resolve() != games[family]:
                raise ValueError(f"Multiple {PROFILES[family].title} installations under {root}")
            games[family] = candidate.resolve()
    if not games:
        raise ValueError(f"No installation with GameData under {root}")
    return games


def current(data, families=None, *, fresh=False):
    versions = json.loads((TOOLS / "content-version.json").read_text(encoding="utf-8"))
    second = data / "swbf2" / ".content"
    if (data / ".prepare-swbf2.json").is_file():
        second = data
    receipts = {SWBF1: (data, ".prepare.json", "mapImportVersion", versions["maps"]),
                SWBF2: (second, ".prepare-swbf2.json", "swbf2Version", versions["swbf2"])}
    if families is None:
        families = [key for key, (folder, receipt, _, _) in receipts.items() if (folder / receipt).is_file()]
    if not families:
        return False
    for family in families:
        folder, name, field, wanted = receipts[family]
        try:
            receipt = json.loads((folder / name).read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return False
        if not isinstance(receipt, dict) or receipt.get(field) != wanted or not (folder / "maps").is_dir():
            return False
        # A server's core-only preparation may leave optional client work pending.
        if receipt.get("failed") or (fresh and receipt.get("skipped")):
            return False
        if family == SWBF2 and (receipt.get("family") != SWBF2 or not (folder / "missions.json").is_file()):
            return False
    return True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("families", "check", "prepare"))
    parser.add_argument("--game", type=Path, help="an installation or the parent folder of both installations")
    parser.add_argument("--data", type=Path, help="the prepared library")
    parser.add_argument("--server", type=Path, help="the bfeserver executable from this release")
    parser.add_argument("--jobs", type=int)
    args = parser.parse_args()
    if args.action != "check" and args.game is None:
        parser.error("--game is required")
    if args.action != "families" and args.data is None:
        parser.error("--data is required")
    games = owned_games(args.game) if args.game else {}
    if args.action == "families":
        print(",".join(sorted(games)))
        return 0
    data = args.data.resolve()
    if args.action == "check":
        return 0 if current(data, games or None) else 1
    if SWBF2 in games and (not args.server or not args.server.is_file()):
        parser.error("preparing Battlefront II requires this release's bfeserver")
    for family, install in sorted(games.items()):
        out = data if family == SWBF1 else data / "swbf2" / ".content"
        env = dict(os.environ, BFE_FAMILY=family, BFE_GAME_DIR=str(install), BFE_CONTENT_DIR=str(out))
        if family == SWBF2:
            env.update(BFE_SCRIPT_TOOL=str(args.server.resolve()), BFE_SCRIPT_TOOL_ARG="--mission-recorder")
        command = [sys.executable, "-u", str(TOOLS / "prepare.py"), "--core-only"]
        if args.jobs is not None:
            command.extend(["--jobs", str(args.jobs)])
        run = subprocess.run(command, env=env)
        if run.returncode:
            return run.returncode
    return 0 if current(data, games, fresh=True) else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError) as error:
        sys.exit(str(error))
