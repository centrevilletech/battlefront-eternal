"""A terrain patch may carry a separate low-LOD vertex/index pair."""
import struct
import sys
import tempfile
import unittest
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
from zero_terrain import parse_terrain, terrain_batches

def chunk(tag, data): return tag + struct.pack('<I', len(data)) + data + bytes(-len(data) % 4)

def ibuf(indices): return chunk(b'IBUF', struct.pack('<I',len(indices)) + struct.pack('<%dH'%len(indices),*indices))

def terrain(cut=False, lod=True):
    info=bytearray(28);struct.pack_into('<f',info,0,1);struct.pack_into('<HH',info,16,8,8)
    vertices=[(0,0,0),(8,0,0),(0,0,8),(8,0,8)]
    v=chunk(b'VBUF',struct.pack('<III',4,28,290)+b''.join(struct.pack('<6f4B',*p,0,1,0,255,255,255,0)for p in vertices))
    if cut:v+=ibuf([0,1,2])
    if lod:v+=chunk(b'VBUF',struct.pack('<III',3,16,130)+bytes(48))+ibuf([0,0,0])
    return chunk(b'INFO',info)+chunk(b'PCHS',chunk(b'COMN',ibuf([0,1,2,3]))+chunk(b'PTCH',v))

class TerrainLOD(unittest.TestCase):
    def test_low_lod_does_not_replace_detailed_strip(self):
        for cut,expected in [(False,6),(True,3)]:
            with self.subTest(cut=cut):
                data=terrain(cut);t=parse_terrain(data,0,len(data))
                self.assertEqual(len(t['indices']),expected)
                baseline=terrain(cut,False)
                self.assertEqual(t,parse_terrain(baseline,0,len(baseline)))

def painted_terrain(patches, slots=10):
    info = bytearray(28)
    struct.pack_into("<f", info, 0, 1)
    struct.pack_into("<HH", info, 16, 16, 8)
    layers = b"".join(f"tile{i}\0".encode() for i in range(slots))
    axes = [0] * slots
    axes[-2] = 3
    return (chunk(b"INFO", info) + chunk(b"LTEX", layers)
            + chunk(b"SCAL", struct.pack(f"<{slots}f", *range(5, 5 + slots)))
            + chunk(b"AXIS", bytes(axes))
            + chunk(b"ROTN", struct.pack(f"<{slots}f", 1., *([0.] * (slots - 1))))
            + chunk(b"PCHS", chunk(b"COMN", ibuf([0, 1, 2, 3])) + b"".join(patches)))


def patch(ids, first=64, second=32, overlays=True, corner=95, height=0):
    points = [(0, height, 0), (8, 0, 0), (0, 0, 8), (8, 0, 8)]

    def vbuf(kind, rows):
        return chunk(b"VBUF", struct.pack("<III", len(rows), len(rows[0]), kind) + b"".join(rows))

    data = chunk(b"INFO", bytes([len(ids), *ids]))
    data += vbuf(20770, [bytes(11) + bytes([second, 0, 0, 0, first])] * 4)
    data += vbuf(290, [struct.pack("<6fI", *p, 0, 1, 0, 0x00808080) for p in points])
    if len(ids) == 4 and overlays:
        # Both overlays use separate vertex lists and indices. The last
        # pass is sparse and in a different order from the compact stream.
        data += vbuf(130, [struct.pack("<3f4B", *p, 0, 0, 0, 159) for p in points])
        data += ibuf([1, 0, 2])
        data += vbuf(130, [struct.pack("<3f4B", *points[n], 0, 0, 0, a) for n, a in [(2, 63), (0, corner), (1, 0)]])
        data += ibuf([2, 1, 0])
    return chunk(b"PTCH", data)


class TerrainPaint(unittest.TestCase):
    def test_four_layer_ids_and_sparse_fourth_pass_meet_the_adjacent_patch(self):
        for ids in [(0, 3, 1, 4), (0, 3, 4, 1), (4, 0, 3, 2), (1, 2, 4, 3)]:
            with self.subTest(ids=ids):
                adjacent = patch([ids[2], ids[0], ids[1]], 159, 64)
                data = painted_terrain([patch(ids), adjacent, adjacent, adjacent], 5)
                ground = parse_terrain(data, 0, len(data))
                rows = list(struct.iter_unpack("8B", ground["weights"]))
                self.assertEqual([sum(r) for r in rows], [255] * 16)
                self.assertEqual([rows[0][i] for i in ids], [64, 32, 64, 95])
                self.assertEqual([rows[2][i] for i in ids], [64, 32, 96, 63])
                self.assertEqual(ground["positions"][1], ground["positions"][4])
                self.assertEqual(rows[1], rows[4])
                self.assertEqual(rows[3], rows[6])
                self.assertEqual(len(ground["indices"]), 24)

    def test_four_layer_edges_share_rounding_but_retain_distinct_source_paint(self):
        ids = [0, 1, 2, 3]
        for first in (62, 63, 2):
            data = painted_terrain([patch(ids), patch(ids, first, corner=0, height=2e-7), patch([0]), patch([0])], 4)
            ground = parse_terrain(data, 0, len(data))
            rows = list(struct.iter_unpack("8B", ground["weights"]))
            self.assertEqual(rows[4][0], first if first == 2 else 64)
            self.assertEqual(sum(rows[4]), 255)
            self.assertEqual(rows[5][0], first)

    def test_local_palettes_retain_all_global_slots_and_projections(self):
        data = painted_terrain([patch([0, 1, 2]), patch([3, 4, 5]), patch([6, 7]), patch([8, 9], 64, 191)])
        ground = parse_terrain(data, 0, len(data))
        batches = list(terrain_batches(ground))
        self.assertEqual([b["layerSlots"] for b in batches], [list(range(8)), [8, 9]])
        self.assertEqual(batches[0]["terrainBounds"], batches[1]["terrainBounds"])
        self.assertEqual(batches[0]["rotations"][0], 1.)
        self.assertEqual(batches[1]["axes"], [3, 0])
        self.assertEqual(batches[1]["layers"], ["tile8", "tile9"])
        self.assertEqual(batches[1]["scales"], [13., 14.])
        self.assertEqual(batches[1]["weights"], bytes([64, 191, 0, 0, 0, 0, 0, 0]) * 4)
        self.assertEqual(sum(len(b["indices"]) for b in batches), len(ground["indices"]))
        for batch in batches:
            self.assertTrue(all(sum(row) == 255 for row in struct.iter_unpack("8B", batch["weights"])))
            self.assertLess(max(batch["indices"]), len(batch["positions"]))

    def test_export_binds_each_weight_file_to_the_correct_mesh(self):
        from extract import save_mesh_buffers, terrain_buckets

        data = painted_terrain([patch([0, 1, 2]), patch([3, 4, 5]), patch([6, 7]), patch([8, 9], 0, 255)])
        ground = parse_terrain(data, 0, len(data))
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            _, indices, meshes = save_mesh_buffers({}, terrain_buckets(ground, out))
            self.assertEqual(len(indices), len(ground["indices"]))
            self.assertEqual([m["weights"] for m in meshes], ["terrain_weights.bin", "terrain_weights_1.bin"])
            for mesh in meshes:
                rows = (out / mesh["weights"]).read_bytes()
                self.assertEqual(len(rows), 8 * mesh["vertexCount"])
                self.assertEqual(mesh["terrainBounds"], [-8, -7, 8, 9])
            self.assertEqual(meshes[1]["layerSlots"], [8, 9])
            self.assertEqual(meshes[1]["axes"], [3, 0])
            self.assertEqual(rows, bytes([0, 255, 0, 0, 0, 0, 0, 0]) * 4)

    def test_unpainted_patch_keeps_geometry_and_uses_slot_zero(self):
        data = painted_terrain([patch([]), patch([9])])
        ground = parse_terrain(data, 0, len(data))
        self.assertEqual(len(ground["indices"]), 12)
        self.assertEqual(ground["weights"], (bytes([255]) + bytes(9)) * 4 + (bytes(9) + bytes([255])) * 4)
        self.assertEqual(next(terrain_batches(ground))["layerSlots"], [0, 9])

    def test_invalid_lists_do_not_silently_paint_defaults(self):
        for ids in ([0, 1, 2, 3, 4], [0, 10], [0, 1, 2, 3]):
            data = painted_terrain([patch(ids, overlays=False)])
            with self.subTest(ids=ids), self.assertRaises(ValueError):
                parse_terrain(data, 0, len(data))


if __name__=='__main__':unittest.main()
