const fs = require("fs");
const vm = require("vm");
const path = require("path");

const FE = path.join(__dirname, "..", "frontend");
const SRC = path.join(FE, "src");
const html = fs.readFileSync(path.join(FE, "index.html"), "utf8");

function parseTable(filePath, lang) {
  const src = fs.readFileSync(filePath, "utf8");
  const dupes = [];
  const seen = new Set();
  for (const m of src.matchAll(/^\s*"([^"]+)"\s*:/gm)) {
    if (seen.has(m[1])) dupes.push(`${lang}.${m[1]}`);
    seen.add(m[1]);
  }
  const start = src.indexOf("= {");
  const end = src.lastIndexOf("}");
  if (start < 0 || end < start) {
    throw new Error(`Could not locate table object in ${filePath}`);
  }
  const objSrc = src.slice(start + 2, end + 1);
  const obj = vm.runInNewContext(`(${objSrc})`);
  return { keys: new Set(Object.keys(obj)), dupes };
}

function walkTs(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walkTs(full, out);
    else if (entry.isFile() && entry.name.endsWith(".ts")) out.push(full);
  }
  return out;
}

const enTable = parseTable(path.join(SRC, "i18n", "en.ts"), "en");
const ruTable = parseTable(path.join(SRC, "i18n", "ru.ts"), "ru");
const en = enTable.keys;
const ru = ruTable.keys;

const used = new Set();
for (const m of html.matchAll(/data-i18n(?:-ph|-title)?="([^"]+)"/g)) used.add(m[1]);

const ids = new Set([...html.matchAll(/id="([^"]+)"/g)].map((m) => m[1]));
const wanted = new Set();

for (const filePath of walkTs(SRC)) {
  const ts = fs.readFileSync(filePath, "utf8");
  for (const m of ts.matchAll(/\bt(?:Dynamic)?\(\s*"([^"]+)"/g)) used.add(m[1]);
  for (const m of ts.matchAll(/\$(?:<[^>()]+>)?\(\s*"([^"]+)"\s*\)/g)) wanted.add(m[1]);
  for (const m of ts.matchAll(/\bsetMsgPlate\(\s*"([^"]+)"/g)) wanted.add(m[1]);
}

const dynamic = (k) =>
  k.startsWith("set.flag.") ||
  k.startsWith("fstate.") ||
  k.startsWith("gv.page.") ||
  k.startsWith("gd.name.") ||
  k.startsWith("mv.issue.");

const problems = [
  ["keys defined twice (the later one silently wins)", [...enTable.dupes, ...ruTable.dupes]],
  ["keys used but missing from en", [...used].filter((k) => !en.has(k) && !dynamic(k))],
  ["keys in en but missing from ru", [...en].filter((k) => !ru.has(k))],
  ["keys in ru but missing from en", [...ru].filter((k) => !en.has(k))],
  ["ids used by frontend/src but absent from index.html", [...wanted].filter((i) => !ids.has(i))],
].filter(([, list]) => list.length);

console.log(`referenced=${used.size} en=${en.size} ru=${ru.size} ids=${ids.size}`);
for (const [what, list] of problems) console.error(`FAIL ${what}: ${list.join(", ")}`);
if (problems.length) process.exit(1);
console.log("ok");
