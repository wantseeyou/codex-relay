import assert from "node:assert/strict";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

// 从双平台完整签名产物生成 Tauri 更新清单，缺件时阻止发布。
export function createManifest({ version, repository, notes, pubDate, files }) {
  assert.match(version, /^\d+\.\d+\.\d+$/);
  assert.match(repository, /^[\w.-]+\/[\w.-]+$/);
  assert.ok(Number.isFinite(Date.parse(pubDate)), "发布日期无效");
  const platforms = {};
  for (const [platform, suffix] of [
    ["darwin-aarch64", ".app.tar.gz"],
    ["windows-x86_64", "_x64-setup.exe"],
  ]) {
    const names = Object.keys(files).filter((name) => name.endsWith(suffix));
    assert.equal(names.length, 1, platform + " 必须有且只有一个更新包");
    const name = names[0];
    assert.ok(!name.includes("/") && !name.includes("\\"), "产物名不能包含目录");
    const signature = files[name + ".sig"]?.toString().trim();
    assert.ok(signature && /^[A-Za-z0-9+/]+={0,2}$/.test(signature), platform + " 缺少有效签名");
    platforms[platform] = {
      signature,
      url: "https://github.com/" + repository + "/releases/download/v" + version + "/" + encodeURIComponent(name),
    };
  }
  return { version, notes, pub_date: pubDate, platforms };
}

// 发布任务只读取构建产物，不读取或上传私钥及本机配置。
function main() {
  const version = JSON.parse(readFileSync("package.json", "utf8")).version;
  assert.equal(process.env.GITHUB_REF_NAME, "v" + version, "标签必须与源码版本一致");
  const files = Object.fromEntries(readdirSync("installers").map((name) => [
    name, name.endsWith(".sig") ? readFileSync("installers/" + name, "utf8") : null,
  ]));
  const manifest = createManifest({
    version,
    repository: process.env.GITHUB_REPOSITORY,
    notes: readFileSync("RELEASE_NOTES.md", "utf8"),
    pubDate: new Date().toISOString(),
    files,
  });
  writeFileSync("installers/latest.json", JSON.stringify(manifest, null, 2) + "\n");
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main();
