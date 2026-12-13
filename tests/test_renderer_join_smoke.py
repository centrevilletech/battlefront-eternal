"""Offline tests for the evidence used by tools/renderer-join-smoke.py."""
import importlib.util
import json
import os
from pathlib import Path
import struct
import tempfile
import unittest
from unittest import mock

TOOL = Path(__file__).resolve().parents[1] / "tools" / "renderer-join-smoke.py"
spec = importlib.util.spec_from_file_location("renderer_join_smoke", TOOL)
smoke = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke)


def info():
    return dict(port=12345, rotation=[smoke.MISSIONS[1]], battle=dict(map="swbf2/kam1", mode="con", era="cw"),
                query="?map=swbf2/kam1&side=rep&mode=con&seed=1&bots=8&match=" + "0" * 32, protocol=5,
                simulation="test", content="bfe-content-sha256-" + "a" * 64, fingerprint="bfe-content-sha256-" + "a" * 64)


def frame(tick, player, motion=0):
    positions = {1: (10, 2, 3), 2: (20, 4, 1)}
    units = {i: ("soldier", i, value) for i, value in positions.items()}
    units[3] = ("soldier", 1, (motion, 1, 2))
    return smoke.Sample(tick, player, player, positions[player], units)


class EvidenceTests(unittest.TestCase):
    def test_private_profiles_do_not_inherit_live_identity_or_bench(self):
        guard = mock.Mock()
        guard.getsockname.return_value = (smoke.LOOPBACK, 49512)
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {
                "BFE_BENCH": "join=unwanted", "BFE_RENDERER": "openxr", "BFE_MASTER_URL": "unwanted",
                "XDG_DATA_HOME": "shared", "WAYLAND_DISPLAY": "existing", "DISPLAY": ":2"}):
            for mode in smoke.CLIENTS:
                home = Path(tmp) / mode
                env = smoke.environment(home, TOOL, guard, ":77")
                self.assertEqual(env["BFE_USER_DATA_DIR"], str(home))
                self.assertEqual(env["XDG_DATA_HOME"], str(home))
                self.assertEqual(env["BFE_MASTER_URL"], "http://127.0.0.1:49512")
                self.assertEqual(env["DISPLAY"], ":77")
                self.assertFalse(env.keys() & {"BFE_BENCH", "BFE_RENDERER", "WAYLAND_DISPLAY"})

    def test_shader_cache_stays_private_even_with_an_explicit_parent_override(self):
        guard = mock.Mock()
        guard.getsockname.return_value = (smoke.LOOPBACK, 49512)
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"MESA_SHADER_CACHE_DIR": "outside"}):
            root = Path(tmp)
            server = smoke.environment(root / "server", TOOL, guard, None)
            self.assertEqual(server["MESA_SHADER_CACHE_DIR"], str(root / "server"))
            for mode in smoke.CLIENTS:
                env = smoke.environment(root / mode, TOOL, guard, ":77", shader_cache=root)
                self.assertEqual(env["MESA_SHADER_CACHE_DIR"], str(root))
            self.assertEqual(os.environ["MESA_SHADER_CACHE_DIR"], "outside")

    def test_correlates_low_fps_clients_without_an_exact_tick_match(self):
        left = [frame(t, 1, t / 60) for t in range(12, 300, 60)]
        right = [frame(t, 2, t / 60) for t in range(20, 300, 60)]
        proof = smoke.replication(left, right)
        self.assertEqual(proof["ticks"], [20, 252])
        self.assertEqual(proof["entities"], {"opengl": 1, "modern": 2})
        self.assertEqual(proof["motion"]["entity"], 3)
        self.assertGreaterEqual(proof["motion"]["meters"], 1)
        self.assertIsNone(smoke.replication(left[:3], right))
        self.assertIsNone(smoke.replication(left, left))
        self.assertIsNone(smoke.replication(left, [frame(t, 2, t / 60) for t in range(340, 600, 60)]))

    def test_motion_must_be_shared_and_the_players_must_see_each_other(self):
        ticks = range(30, 300, 30)
        stationary = [frame(t, 1) for t in ticks]
        moving = [frame(t, 2, t / 60) for t in ticks]
        self.assertIsNone(smoke.replication(stationary, moving))
        other = [frame(t, 1, t / 60) for t in ticks]
        for row in moving:
            del row.units[1]
        self.assertIsNone(smoke.replication(other, moving))
        for row in moving:
            row.units[1] = ("soldier", 1, (20, 2, 3))
        self.assertIsNone(smoke.replication(other, moving))

    def test_controlled_movement_requires_both_avatars_in_both_views(self):
        def moved(tick, player):
            sample = frame(tick, player, motion=tick / 60)
            for i in (1, 2):
                kind, team, (x, y, z) = sample.units[i]
                sample.units[i] = (kind, team, (x, y, z + tick / 150))
            return sample._replace(position=sample.units[player][2])

        left, right = [[moved(t, i) for t in range(30, 300, 30)] for i in (1, 2)]
        origin = left[0], right[0]
        proof = smoke.replication(left, right, origin)
        self.assertEqual(proof["controlledMovementMeters"], {"opengl": 1.6, "modern": 1.6})
        # Bot motion and the owner's position still advance, but the other
        # client only sees the second player standing at the spawn point.
        for sample in left:
            sample.units[2] = left[0].units[2]
        self.assertTrue(smoke.replication(left, right))
        self.assertIsNone(smoke.replication(left, right, origin))

    def test_obstructed_spawn_retries_only_the_blocked_player(self):
        probe = smoke.MovementProbe()
        views = [[frame(1, i)] for i in (1, 2)]
        self.assertEqual(probe.command(views), (["opengl", "modern"], "w"))
        self.assertIsNone(probe.command(views))
        for i, samples in enumerate(views, 1):
            current = frame(601, i)
            position = (12, 2, 3)
            current.units[1] = ("soldier", 1, position)
            samples.append(current._replace(position=position) if i == 1 else current)
        self.assertEqual(probe.command(views), (["modern"], "a"))
        views[1].clear()
        self.assertIsNone(probe.command(views))
        self.assertIsNone(probe.origin)

    @mock.patch.object(smoke.subprocess, "check_output")
    @mock.patch.object(smoke.time, "sleep", side_effect=KeyboardInterrupt)
    def test_interrupted_probe_releases_the_key_in_its_private_window(self, _sleep, xdo):
        children = {name: mock.Mock(pid=i, poll=lambda: None) for i, name in enumerate(("xvfb", *smoke.CLIENTS), 1)}
        xdo.side_effect = ["1034", "3", "", ""]
        with self.assertRaises(KeyboardInterrupt):
            smoke.move_players(children, TOOL.parent, ":55", smoke.time.monotonic() + 10, ["modern"], "s")
        self.assertEqual(xdo.call_args.args[0], ["xdotool", "keyup", "s"])
        self.assertEqual(xdo.call_args.kwargs["env"]["DISPLAY"], ":55")

    @mock.patch.object(smoke.subprocess, "check_output")
    def test_movement_never_targets_a_desktop_or_an_unowned_window(self, xdo):
        with self.assertRaisesRegex(RuntimeError, "private Xvfb"):
            smoke.move_players({}, TOOL.parent, ":55", 0)
        xdo.assert_not_called()
        children = {name: mock.Mock(pid=i, poll=lambda: None) for i, name in enumerate(("xvfb", *smoke.CLIENTS), 1)}
        xdo.side_effect = ["1034", "999"]
        with self.assertRaisesRegex(RuntimeError, "ambiguous"):
            smoke.move_players(children, TOOL.parent, ":55", smoke.time.monotonic() + 10)
        self.assertEqual([call.args[0][1] for call in xdo.call_args_list], ["search", "getwindowpid"])
        self.assertEqual(xdo.call_args.kwargs["env"]["DISPLAY"], ":55")

    def test_partial_writes_repeated_authority_ticks_and_death(self):
        header = dict(bench=1, build="native", map="kam1", hz=60,
                      unitColumns=["kind", "team", "id", "alive", "x", "y", "z"])
        player = dict(alive=True, spawnScreen=False, team=1, id=4, auth=dict(tick=11, pos=[1, 2, 3]))
        row = dict(player=player, units=[["soldier", 2, 5, True, 4, 5, 6]])
        with tempfile.TemporaryDirectory() as tmp:
            reader = smoke.Bench(Path(tmp), "kam1")
            reader.path.write_text(json.dumps(header) + "\n" + json.dumps(row), encoding="utf-8")
            reader.read()
            self.assertFalse(reader.samples)
            with reader.path.open("a", encoding="utf-8") as output:
                output.write("\n" + json.dumps(row) + "\n")
            reader.read()
            self.assertEqual(len(reader.samples), 1)
            self.assertEqual(reader.samples[0].units[5], ("soldier", 2, (4, 5, 6)))
            player.update(alive=False)
            with reader.path.open("a", encoding="utf-8") as output:
                output.write(json.dumps(row) + "\n")
            reader.read()
            self.assertFalse(reader.samples)

    def test_replay_requires_live_matching_content(self):
        server = info()
        header = dict(source="Client", family="swbf2", map="kam1", setup=dict(mode="con", scores_only=False),
                      tick_rate=60, query="?map=swbf2/kam1&side=rep&mode=con&seed=1", protocol=5,
                      simulation="test", fingerprint=server["fingerprint"])
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            (home / "replays").mkdir()
            recording = home / "replays" / "battle.partial"
            body = json.dumps(header).encode()
            prefix = struct.pack("<8sII", b"BFEREPL\0", 1, len(body))
            recording.write_bytes(prefix + body[:-1])
            self.assertFalse(smoke.check_replay(home, server, "swbf2", "kam1"))
            recording.write_bytes(prefix + body)
            self.assertTrue(smoke.check_replay(home, server, "swbf2", "kam1"))
            for field in ("fingerprint", "protocol", "simulation"):
                with self.subTest(field=field), self.assertRaisesRegex(RuntimeError, field):
                    smoke.check_replay(home, {**server, field: "other"}, "swbf2", "kam1")
            with self.assertRaisesRegex(RuntimeError, "seed"):
                smoke.check_replay(home, {**server, "query": server["query"].replace("seed=1", "seed=3")}, "swbf2", "kam1")
            header["setup"]["scores_only"] = True
            body = json.dumps(header).encode()
            recording.write_bytes(struct.pack("<8sII", b"BFEREPL\0", 1, len(body)) + body)
            with self.assertRaisesRegex(RuntimeError, "spectator"):
                smoke.check_replay(home, server, "swbf2", "kam1")

    def test_server_must_have_the_exact_mission_and_match(self):
        server = info()
        self.assertEqual(smoke.check_info(server, smoke.MISSIONS[1], 12345), "0" * 32)
        for field, value in (("content", "bogus"), ("query", "?map=swbf2/kam1"), ("port", 11111), ("rotation", [])):
            with self.subTest(field=field), self.assertRaises(RuntimeError):
                smoke.check_info({**server, field: value}, smoke.MISSIONS[1], 12345)

    def test_roster_requires_distinct_direct_players_on_our_server(self):
        players = [dict(name=name, id=name, address=smoke.LOOPBACK, net=dict(transport="udp",
                        path=dict(kind="direct", address=smoke.LOOPBACK), totalPacketsIn=3, totalPacketsOut=4))
                   for name in smoke.CLIENTS.values()]
        status = dict(ok=True, multiplayerReady=True, pid=9, players=players,
                      transport=dict(sessionsActive=2, worldTickErrors=0, worldTicksRefused=0))
        self.assertEqual(set(smoke.roster(status, 9)), set(smoke.CLIENTS.values()))
        with self.assertRaisesRegex(RuntimeError, "server"):
            smoke.roster(status, 10)
        players[0]["net"]["path"]["kind"] = "relay"
        with self.assertRaisesRegex(RuntimeError, "loopback"):
            smoke.roster(status, 9)
        players[0]["net"]["path"]["kind"] = "direct"
        players[0]["id"] = players[1]["id"]
        with self.assertRaisesRegex(RuntimeError, "identity"):
            smoke.roster(status, 9)

    def test_openxr_only_changes_the_wgpu_player(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(smoke, "launch") as launch:
            root = Path(tmp)
            args = mock.Mock(content_dir=root, client_bin=TOOL)
            for mode in smoke.CLIENTS:
                (root / mode).mkdir()
            for args.openxr, expected in ((True, "openxr"), (False, "modern")):
                for mode, requested in (("opengl", "opengl"), ("modern", expected)):
                    env = {}
                    smoke.start_client({}, root, args, mode, "kam1", 12345, env)
                    saved = json.loads((root / mode / "player-settings.json").read_text(encoding="utf-8"))
                    self.assertEqual(saved["values"]["renderer"], requested)
                    self.assertEqual(env["BFE_RENDERER"], requested)
                    self.assertEqual("--desktop-gl" in launch.call_args.args[3], mode == "opengl")

    def test_openxr_requires_projection_submission_and_native_hud(self):
        log = ("OpenXR stereo (R8G8B8A8_SRGB, Rgba8UnormSrgb), left [800, 800], right [800, 800]\n"
               "startup: active renderer openxr\nonline join: 127.0.0.1:12345 answered\n"
               "graphics: wgpu Vulkan on test device\nbench: battle 1 started map=kam1\n"
               "graphics: wgpu battle HUD native\n")
        self.assertIsNone(smoke.renderer(log, "openxr", 12345, "kam1"))
        log += "graphics: OpenXR stereo battle frame submitted\n"
        self.assertEqual(smoke.renderer(log, "openxr", 12345, "kam1"), "wgpu Vulkan OpenXR")
        canvas = log.replace("HUD native", "HUD using interface canvas")
        self.assertIsNone(smoke.renderer(canvas, "openxr", 12345, "kam1"))
        for rejected in (log.replace("Vulkan", "Metal"), log.replace("renderer openxr", "renderer modern"),
                         log + "graphics: OpenXR stopped (lost), continuing on desktop wgpu\n",
                         log + "graphics: OpenXR unavailable (missing), using desktop wgpu\n"):
            with self.assertRaises(RuntimeError):
                smoke.renderer(rejected, "openxr", 12345, "kam1")

    def test_renderer_selection_alone_is_insufficient(self):
        log = ("startup: active renderer modern\nonline join: 127.0.0.1:12345 answered\n"
               "bench: battle 1 started map=kam1\ngraphics: wgpu Metal on test\n")
        self.assertIsNone(smoke.renderer(log, "modern", 12345, "kam1"))
        log += "graphics: wgpu battle HUD native\n"
        self.assertEqual(smoke.renderer(log, "modern", 12345, "kam1"), "wgpu Metal")
        self.assertIsNone(smoke.renderer(log, "modern", 23456, "kam1"))
        with self.assertRaisesRegex(RuntimeError, "using OpenGL"):
            smoke.renderer(log + "graphics: using OpenGL for this map", "modern", 12345, "kam1")
        with self.assertRaisesRegex(RuntimeError, "validation error"):
            smoke.renderer(log + "Validation Error", "modern", 12345, "kam1")
        with self.assertRaisesRegex(RuntimeError, "unexpected wgpu backend"):
            smoke.renderer(log.replace("Metal", "Gl"), "modern", 12345, "kam1")
        gl = log.split("graphics:")[0].replace("renderer modern", "renderer opengl") + "desktop OpenGL context\n"
        self.assertEqual(smoke.renderer(gl, "opengl", 12345, "kam1"), "OpenGL")
        with self.assertRaisesRegex(RuntimeError, "selected opengl"):
            smoke.renderer(gl, "modern", 12345, "kam1")

    def test_traffic_must_belong_to_the_original_two_identities(self):
        initial = {"a": ("id1", 7, 3), "b": ("id2", 6, 8)}
        active = {"b": ("id2", 8, 10), "a": ("id1", 10, 4)}
        self.assertEqual(smoke.packet_deltas(initial, active), {"a": [3, 1], "b": [2, 2]})
        for change in ({"b": active["b"]}, {**active, "a": ("replacement", 100, 100)}):
            with self.assertRaisesRegex(RuntimeError, "changed or left"):
                smoke.packet_deltas(initial, change)
