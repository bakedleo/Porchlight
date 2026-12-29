// The licences of libmpv and of the Rust libraries inside the program, for the LICENSE file of a release.
//   node tools/notices.mjs [file]     adds them to the file, or prints them (Markdown); fails when a library has none
import { execFileSync } from "node:child_process";
import { appendFileSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join } from "node:path";

const mpvSource = "afd386480"; // the commit in the version of libmpv-2.dll; change it with the DLL
const target = "x86_64-pc-windows-msvc";
const cargo = (...args) => execFileSync("cargo", args, { encoding: "utf8", maxBuffer: 1 << 28 });
const all = JSON.parse(cargo("metadata", "--format-version", "1", "--locked", "--filter-platform", target)).packages;
// what is really linked: no build tools, no macros
const tree = cargo("tree", "-e", "normal,no-proc-macro", "--target", target, "--prefix", "none", "--locked", "-f", "{p}");
const linked = [...new Set(tree.split(/\r?\n/).map((l) => l.split(" ").slice(0, 2).join(" ")))].filter((l) => l && !l.startsWith("porchlight ")).sort();

const MIT = `Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.`;

const texts = new Map(); // text -> names
const plain = []; // without a file of their own, under a licence whose text is here anyway
const slint = [];
let slintText = "";
let gpl = "";
let apache = "";
const put = (text, name) => {
  const key = text.replace(/\r/g, "").trim();
  texts.set(key, [...(texts.get(key) ?? []), name]);
};
for (const name of linked) {
  const [crate, v] = name.split(" ");
  const p = all.find((p) => p.name === crate && "v" + p.version === v);
  if (!p) throw new Error(`cargo metadata does not know ${name}`);
  const licence = p.license ?? "";
  if (licence.includes("LicenseRef-Slint-Royalty-free-2.0")) {
    slint.push(name);
    if (crate === "slint") {
      const text = (f) => readFileSync(join(dirname(p.manifest_path), "LICENSES", f), "utf8").replace(/\r/g, "").trim();
      slintText = text("LicenseRef-Slint-Royalty-free-2.0.md");
      gpl = text("GPL-3.0-only.txt");
    }
    continue;
  }
  const dir = dirname(p.manifest_path);
  let files = readdirSync(dir).filter((f) => /^(licen[cs]e|copying|notice|copyright|unlicense)/i.test(f) && statSync(join(dir, f)).isFile());
  if (crate === "serde") apache = readFileSync(join(dir, "LICENSE-APACHE"), "utf8").replace(/\r/g, "").trim();
  // where we may choose, MIT is the shortest
  const mit = files.filter((f) => /mit/i.test(f));
  if (mit.length && /\bMIT\b/.test(licence) && !licence.includes("AND")) files = mit;
  if (files.length) for (const f of files) put(readFileSync(join(dir, f), "utf8"), name);
  else if (/Apache-2\.0|BSL-1\.0/.test(licence)) plain.push(`${name} (${licence.includes("Apache-2.0") ? "Apache-2.0" : "BSL-1.0"})`);
  else if (licence === "MIT") put(`MIT License\n\nCopyright (c) ${p.authors.join(", ") || `the authors of ${crate}`}\n\n${MIT}`, name);
  else throw new Error(`no licence text for ${name}: ${licence}`);
}
const list = (names) => names.map((n) => `- ${n}`).join("\n");
const out = [
  `

------------------------------------------------------------------------

# Work of others in this download

The license above is for Porchlight itself. This download also contains the work of others, under the licenses below.

## libmpv (libmpv-2.dll)

The video player library of mpv, https://mpv.io, Copyright (c) 2000-2026 mpv/MPlayer/mplayer2 projects. It has FFmpeg, x264,
x265 and other libraries built in. This build is under the GNU General Public License, whose version 3 is below. When you pass on
this download as a whole, the terms of that version apply to it.

Porchlight uses it unchanged, as built by https://github.com/shinchiro/mpv-winbuild-cmake from mpv ${mpvSource}.
- Source of mpv: https://github.com/mpv-player/mpv/tree/${mpvSource}
- Build scripts, which fetch the source of every library in it: https://github.com/shinchiro/mpv-winbuild-cmake

~~~text
${gpl}
~~~`,
  "## Rust libraries",
  "The program contains the libraries below, and the Rust standard library (Copyright (c) The Rust Project Contributors,\nMIT or Apache License 2.0).",
  `### Slint\n\nBy SixtyFPS GmbH, https://slint.dev, under the license below, or the GNU General Public License 3 above.\n\n${list(slint)}\n\n~~~text\n${slintText}\n~~~\n\nSlint's logo in the app is by SixtyFPS GmbH too, under the Creative Commons Attribution-NoDerivatives 4.0 International license:\nhttps://creativecommons.org/licenses/by-nd/4.0/legalcode`,
  `### Without a notice of their own\n\nThe Boost Software License 1.0 (BSL-1.0) is at https://www.boost.org/LICENSE_1_0.txt. The Apache License 2.0:\n\n${list(plain)}\n\n~~~text\n${apache}\n~~~`,
];
for (const [text, names] of texts) out.push(`### ${names.join(", ")}\n\n~~~text\n${text}\n~~~`);
if (!slintText || !gpl || !apache) throw new Error("a licence text is missing");
const text = out.join("\n\n") + "\n";
if (process.argv[2]) appendFileSync(process.argv[2], text);
else process.stdout.write(text);
