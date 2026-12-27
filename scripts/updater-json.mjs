// 根据各安装包的 .sig 生成自动升级用的 latest.json，缺任何一个平台都直接失败。
// 用法: node scripts/updater-json.mjs <版本号> <放 .sig 的目录> <输出文件>
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [version, dir, out] = process.argv.slice(2);
if (!version || !dir || !out) {
  console.error("用法: node scripts/updater-json.mjs <版本号> <放 .sig 的目录> <输出文件>");
  process.exit(2);
}
const base = `https://github.com/luckySpro/rustkodo-browser/releases/download/v${version}`;
const files = {
  "darwin-aarch64": "BucketFerry_aarch64.app.tar.gz",
  "darwin-aarch64-app": "BucketFerry_aarch64.app.tar.gz",
  "darwin-x86_64": "BucketFerry_x64.app.tar.gz",
  "darwin-x86_64-app": "BucketFerry_x64.app.tar.gz",
  "windows-x86_64": `BucketFerry_${version}_x64-setup.exe`,
  "windows-x86_64-nsis": `BucketFerry_${version}_x64-setup.exe`,
  "linux-x86_64": `BucketFerry_${version}_amd64.AppImage`,
  "linux-x86_64-appimage": `BucketFerry_${version}_amd64.AppImage`,
  "linux-x86_64-deb": `BucketFerry_${version}_amd64.deb`,
  "linux-x86_64-rpm": `BucketFerry-${version}-1.x86_64.rpm`,
};

const platforms = {};
for (const [platform, file] of Object.entries(files)) {
  const signature = readFileSync(join(dir, `${file}.sig`), "utf8").trim();
  // 签名里带着版本号，防止拿到别的版本的签名
  const text = Buffer.from(signature, "base64").toString("utf8");
  if (!text.includes(`version:${version}\n`)) throw new Error(`${file}.sig 不是 ${version} 的签名`);
  platforms[platform] = { signature, url: `${base}/${file}` };
}
writeFileSync(out, JSON.stringify({ version, notes: "", pub_date: new Date().toISOString(), platforms }, null, 2));
