import fs from "node:fs";
import path from "node:path";

const root = path.resolve(import.meta.dir, "..");
const frontendDir = path.join(root, "frontend");
const outDir = path.join(root, "dist");

fs.rmSync(outDir, { recursive: true, force: true });
fs.mkdirSync(outDir, { recursive: true });

const result = await Bun.build({
  entrypoints: [path.join(frontendDir, "src", "main.ts")],
  outdir: outDir,
  target: "browser",
  format: "iife",
  naming: "app.js",
  sourcemap: "none",
});

if (!result.success) {
  for (const log of result.logs) {
    console.error(log);
  }
  throw new Error("Frontend bundle build failed");
}

fs.copyFileSync(path.join(frontendDir, "index.html"), path.join(outDir, "index.html"));
fs.copyFileSync(path.join(frontendDir, "style.css"), path.join(outDir, "style.css"));
fs.cpSync(path.join(frontendDir, "fonts"), path.join(outDir, "fonts"), { recursive: true });
