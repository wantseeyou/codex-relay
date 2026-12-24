import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

// 校验安装包、界面及发布标签使用同一版本。
const read = (path) =>
  readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const version = JSON.parse(read("package.json")).version;
const lock = JSON.parse(read("package-lock.json"));
assert.match(version, /^\d+\.\d+\.\d+$/);
assert.equal(lock.version, version);
assert.equal(lock.packages[""].version, version);
assert.equal(JSON.parse(read("src-tauri/tauri.conf.json")).version, version);
assert.equal(
  read("src-tauri/Cargo.toml").match(/^version = "([^"]+)"/m)?.[1],
  version,
);
assert.equal(
  read("src-tauri/Cargo.lock").match(
    /name = "codex-relay"\r?\nversion = "([^"]+)"/,
  )?.[1],
  version,
);
assert.ok(read("ui/index.html").includes(`<small id="app-version">${version}</small>`));
if (process.env.GITHUB_REF_TYPE === "tag") {
  assert.equal(process.env.GITHUB_REF_NAME, `v${version}`);
}
console.log(`Version verified: ${version}`);
