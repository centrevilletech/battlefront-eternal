// Electron's fs reads a path ending in .asar as an archive to look inside;
// the updater copies, hashes and deletes app.asar as the plain file it is
// (original-fs, in Electron; plain fs in Node).
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
let fs;
try { fs = require("original-fs"); } catch { fs = require("node:fs"); }
export default fs;

// Read a small local record through one open file, including the growth check.
export function readTextFile(file, limit = 1 << 20) {
  const fd = fs.openSync(file, fs.constants.O_RDONLY | (fs.constants.O_NONBLOCK ?? 0));
  try {
    const stat = fs.fstatSync(fd);
    if (!stat.isFile() || stat.size > limit) throw Error("Update record exceeds its file limit");
    const bytes = Buffer.alloc(stat.size + 1);
    let count = 0;
    while (count < bytes.length) {
      const n = fs.readSync(fd, bytes, count, bytes.length - count, null);
      if (!n) break;
      count += n;
    }
    if (count > stat.size) throw Error("Update record changed while reading");
    return bytes.toString("utf8", 0, count);
  } finally {
    fs.closeSync(fd);
  }
}
