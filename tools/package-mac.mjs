// node tools/package-mac.mjs: puts the source and the double-click build script into dist/wisp-mac.zip.
// The zip is written here because Windows tools drop the "this file may be run" mark the script needs.
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import assert from 'node:assert';

const root = path.join(import.meta.dirname, '..');
const read = (name) => fs.readFileSync(path.join(root, name));
const unixText = (name) => Buffer.from(read(name).toString('utf8').replace(/\r\n/g, '\n'));

// The icon: the largest picture inside wisp.ico, which is a PNG already.
const ico = read('src/wisp.ico');
const pictures = Array.from({ length: ico.readUInt16LE(4) }, (_, i) => 6 + 16 * i).map((at) => ico.subarray(ico.readUInt32LE(at + 12), ico.readUInt32LE(at + 12) + ico.readUInt32LE(at + 8)));
const icon = pictures.sort((a, b) => b.length - a.length)[0];
assert(icon.subarray(1, 4).toString() === 'PNG', 'the largest icon is not a PNG');

const files = [
  ['Wisp Kur.command', unixText('mac/kur.command'), 0o100755],
  ['OKU.txt', read('mac/OKU.txt')],
  ['icon.png', icon],
  ...['Cargo.toml', 'Cargo.lock', 'build.rs', 'THIRD-PARTY.md', ...fs.readdirSync(path.join(root, 'src')).map((f) => `src/${f}`)].map((f) => [f, read(f)]),
];

const parts = [], index = [];
let offset = 0;
// The real time: a build that keeps its folder between versions rebuilds what is newer than the last one.
const now = new Date();
const time = (now.getHours() << 11) | (now.getMinutes() << 5) | (now.getSeconds() >> 1);
const date = ((now.getFullYear() - 1980) << 9) | ((now.getMonth() + 1) << 5) | now.getDate();
for (const [name, data, mode = 0o100644] of files) {
  const packed = zlib.deflateRawSync(data, { level: 9 }), title = Buffer.from(`wisp-mac/${name}`);
  // version needed, flags (UTF-8 names), deflate, time, date, crc, sizes, name length, extra length
  const common = Buffer.alloc(26);
  [20, 0x800, 8, time, date].forEach((v, i) => common.writeUInt16LE(v, i * 2));
  [zlib.crc32(data), packed.length, data.length].forEach((v, i) => common.writeUInt32LE(v, 10 + i * 4));
  common.writeUInt16LE(title.length, 22);
  const local = Buffer.concat([Buffer.from('PK\x03\x04'), common, title, packed]);
  // made by Unix (3), so the mode in the last field counts
  const head = Buffer.from('PK\x01\x02\x14\x03'), tail = Buffer.alloc(14);
  tail.writeUInt32LE((mode << 16) >>> 0, 6);
  tail.writeUInt32LE(offset, 10);
  index.push(Buffer.concat([head, common, tail, title]));
  parts.push(local);
  offset += local.length;
}
const table = Buffer.concat(index), end = Buffer.alloc(22);
end.write('PK\x05\x06');
end.writeUInt16LE(files.length, 8);
end.writeUInt16LE(files.length, 10);
end.writeUInt32LE(table.length, 12);
end.writeUInt32LE(offset, 16);
fs.mkdirSync(path.join(root, 'dist'), { recursive: true });
fs.writeFileSync(path.join(root, 'dist/wisp-mac.zip'), Buffer.concat([...parts, table, end]));

assert(!files[0][1].includes('\r'), 'the script must have Unix line ends');
console.log(`dist/wisp-mac.zip: ${files.length} files, ${offset + table.length + 22} bytes`);
