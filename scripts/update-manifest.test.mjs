import assert from "node:assert/strict";
import test from "node:test";
import { createManifest } from "./create-update-manifest.mjs";

// 使用固定的模拟产物验证发布契约，不依赖真实 GitHub 或签名凭证。
function fixture() {
  return {
    version: "1.0.7", repository: "wantseeyou/codex-relay", notes: "更新说明", pubDate: "2026-12-13T00:00:00Z",
    files: { "Pty-Codex-Relay.app.tar.gz": null, "Pty-Codex-Relay.app.tar.gz.sig": "YWJj",
      "Pty-Codex-Relay_1.0.7_x64-setup.exe": null, "Pty-Codex-Relay_1.0.7_x64-setup.exe.sig": "ZGVm" },
  };
}

test("完整双平台产物生成固定标签下载地址和签名", () => {
  const result = createManifest(fixture());
  assert.equal(result.version, "1.0.7");
  assert.equal(result.notes, "更新说明");
  assert.deepEqual(Object.keys(result.platforms), ["darwin-aarch64", "windows-x86_64"]);
  assert.equal(result.platforms["windows-x86_64"].signature, "ZGVm");
  assert.equal(result.platforms["darwin-aarch64"].url,
    "https://github.com/wantseeyou/codex-relay/releases/download/v1.0.7/Pty-Codex-Relay.app.tar.gz");
});
for (const name of Object.keys(fixture().files)) {
  test("缺失产物或签名时拒绝发布：" + name, () => {
    const input = fixture(); delete input.files[name];
    assert.throws(() => createManifest(input));
  });
}

test("重复平台包、空签名和错误版本均拒绝发布", () => {
  const input = fixture(); input.files["duplicate_x64-setup.exe"] = null;
  assert.throws(() => createManifest(input));
  const empty = fixture(); empty.files["Pty-Codex-Relay.app.tar.gz.sig"] = "";
  assert.throws(() => createManifest(empty));
  assert.throws(() => createManifest({ ...fixture(), version: "../main" }));
});
