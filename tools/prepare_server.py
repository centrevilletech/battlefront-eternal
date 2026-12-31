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


def second_game_dir(data):
    """Keep a standalone Battlefront II library in its existing location."""
    return data if os.path.lexists(data / ".prepare-swbf2.json") else data / SWBF2 / ".content"


def menu_present(data):
    path = data / "missions.json"
    try:
        menu = json.loads(path.read_bytes())
    except (OSError, ValueError):
        return False
    return isinstance(menu, dict) and isinstance(menu.get("missions"), list)


def check_standalone(data, games):
    """A standalone library cannot share its destination with the first game."""
    import zero_outputs2 as products
    from zero_mission2 import rows_by_path

    if set(games) != {SWBF2} or os.path.lexists(data / ".prepare.json") or os.path.lexists(data / SWBF2 / ".content"):
        raise ValueError(f"Choose a separate data folder for a mixed library. {data} contains standalone Battlefront II data.")
    if products.destination_origin(data) != "dedicated":
        raise ValueError(f"Cannot identify a standalone Battlefront II library in {data}.")
    products.check_existing(data / "missions.json", directory=False)
    if (data / "missions.json").exists() and not menu_present(data):
        raise ValueError(f"Unrecognized mission list in {data}. Nothing was changed.")
    receipt = json.loads((data / ".prepare-swbf2.json").read_bytes())
    if not isinstance(receipt.get("game"), str) or not isinstance(receipt.get("done"), list):
        raise ValueError(f"Cannot identify the installation that prepared {data}. Nothing was changed.")
    recorded = set()
    for key in ("outputs", "previousOutputs"):
        groups = receipt.get(key)
        if isinstance(groups, dict):
            for rows in groups.values():
                recorded.update(rows_by_path(rows))
    for rows in products.inventory(data, standalone=True).values():
        # A textures step that was stopped leaves KTX2 copies beside their PNGs that no row lists yet. A list
        # that is no good is no stranger either: the preparation keeps it in a backup and goes on.
        copies = products.texture_copies(rows)
        for path, *_ in rows:
            if path not in recorded and path not in copies:
                raise ValueError(f"Unrecognized file in the standalone library: {data / path}. Nothing was changed.")


def second_game_finished(folder, receipt, versions, *, standalone):
    """Only accept a finished plan with its core products still on disk."""
    import zero_outputs2 as products
    from zero_mission2 import rows_by_path

    if not products.maps_compatible(receipt.get("mapImportVersion"), versions["maps"]):
        return False
    stamps = {"version": "state", "muzzleVersion": "sides", "commonVersion": "common"}
    if any(receipt.get(key) != versions[version] for key, version in stamps.items()) or receipt.get("clearing"):
        return False
    plan, done, outputs = (receipt.get(key) for key in ("plan", "done", "outputs"))
    if (receipt.get("family") != SWBF2 or not menu_present(folder)
            or receipt.get("complete") is not True or receipt.get("failed") != [] or receipt.get("skipped") != []
            or receipt.get("addOns") != [] or not isinstance(plan, list) or not isinstance(done, list)
            or not all(isinstance(k, str) for k in plan + done) or len(set(plan)) != len(plan)
            or "common" not in plan or not any(k.startswith("map:") for k in plan) or not set(plan) <= set(done)
            or not isinstance(outputs, dict) or not isinstance(outputs.get("*"), list)):
        return False
    if any(key != "*" and key not in plan and (rows != [] or key not in done) for key, rows in outputs.items()):
        return False
    try:
        actual = products.inventory(folder, standalone=standalone)
    except (OSError, ValueError):
        return False
    if set(actual) - set(plan) - {"*"}:
        return False
    for step in plan:
        rows = actual.get(step, [])
        listed = rows_by_path(outputs.get(step))
        copies = products.texture_copies(rows) - products.unproven_lists(folder, rows, listed)
        if not products.matches(outputs.get(step), [row for row in rows if row[0] in listed or row[0] not in copies]):
            return False
        if step == "common" or step.startswith(("map:", "side:")):
            if not products.core_present(step, rows):
                return False
        elif step.startswith("effects:"):
            if not any(row[0].endswith("/effects.json") and row[1] for row in rows):
                return False
        elif not step.startswith("audio:"):
            return False
    # Optional drawing packs can finish outside the recorded plan.
    def shared(rows):
        return [row for row in rows if not (isinstance(row, list) and row and isinstance(row[0], str)
                                           and row[0].split("/", 1)[0] in products.OPTIONAL_PACKS)]
    return products.matches(shared(outputs["*"]), shared(actual.get("*", [])))


def current(data, families=None, *, fresh=False):
    versions = json.loads((TOOLS / "content-version.json").read_text(encoding="utf-8"))
    second = second_game_dir(data)
    if second == data and (os.path.lexists(data / ".prepare.json") or os.path.lexists(data / SWBF2 / ".content")):
        return False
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
        if not isinstance(receipt, dict) or not (folder / "maps").is_dir():
            return False
        if receipt.get(field) != wanted:
            return False
        # A 2004 core-only preparation may leave optional client work pending.
        if receipt.get("failed") or (fresh and receipt.get("skipped")):
            return False
        if family == SWBF2 and not second_game_finished(folder, receipt, versions, standalone=second == data):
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
    second = second_game_dir(data)
    if second == data:
        check_standalone(data, games)
    elif os.path.lexists(data / ".bfe-family.json"):
        raise ValueError(f"Cannot identify a standalone library without its preparation receipt in {data}.")
    for family, install in sorted(games.items()):
        out = data if family == SWBF1 else second
        env = dict(os.environ, BFE_FAMILY=family, BFE_GAME_DIR=str(install), BFE_CONTENT_DIR=str(out))
        env.pop("BFE_KEEP_COMPLETE", None)
        env.pop("BFE_STANDALONE_SERVER_DIR", None)
        command = [sys.executable, "-u", str(TOOLS / "prepare.py")]
        if family == SWBF2:
            # PLAY NOW runs the core plan and marks it complete on success.
            # --core-only leaves an unfinished receipt that cannot admit mods.
            env.update(BFE_SCRIPT_TOOL=str(args.server.resolve()), BFE_SCRIPT_TOOL_ARG="--mission-recorder",
                       BFE_DEFER_EXTRAS="1")
            if out == data:
                env["BFE_STANDALONE_SERVER_DIR"] = str(data)
        else:
            command.append("--core-only")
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
