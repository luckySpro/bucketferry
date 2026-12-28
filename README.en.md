# BucketFerry

### 🌐 [简体中文](README.md) | English

BucketFerry (云渡) is a desktop client and command-line tool for object storage. It manages buckets on Qiniu, Alibaba Cloud, Tencent Cloud, Amazon S3 and other providers in one app. It is built for **downloading and moving huge numbers of small files**: transfers run in parallel over many connections, jobs with millions of files stay stable, and every job keeps a local manifest. After a network drop, crash or restart it picks up where it stopped, and later runs fetch only what is new or changed.

Written in Rust + Tauri 2 + Vue 3. Runs on Windows, macOS and Linux, with the interface in English, Simplified Chinese, Traditional Chinese and Japanese. Formerly named RustKodo Browser.

**[Download the latest release](https://github.com/luckySpro/bucketferry/releases/latest)** · [Features](#features) · [Command line](#command-line) · [Benchmarks (Chinese)](docs/v1/BENCHMARK.md)

> Inspired by the use case of [qiniu/kodo-browser](https://github.com/qiniu/kodo-browser). This is an independent implementation and contains none of its code or branding. M&J Group · 473276@qq.com

| | |
| --- | --- |
| ![Files](docs/screenshots/en-files.png) Browse buckets and folders | ![Transfers](docs/screenshots/en-transfer.png) Live speed, concurrency and the job manifest |

Screenshots use demo data. More are in the [Chinese README](README.md#截图).

## Strengths and limitations

**Strengths**

- **Fast with small files.** Concurrency starts at 64 and climbs to 512 automatically, spread over 32 connection pools. On a real Qiniu bucket it downloaded about 1,250 files per second (30–200 KB images, from an overseas cloud host), more than ten times v0.1.0.
- **Stable at scale.** The manifest lives in a local SQLite database, so memory use does not grow with the number of files. A one-million-file stress test against a local mock server peaked at 51 MB.
- **Resumable.** After a network drop, a killed process or a restart, finished files are not downloaded again and large files continue from their completed parts.
- **Incremental sync.** Only new and changed files are downloaded. Files deleted remotely are just marked by default; local copies are removed only after you confirm.
- **Many providers in one app.** More than ten providers are supported, and secret keys are stored in the system keychain.
- **Help for slow disks.** Speed diagnosis shows whether the disk or the network is the bottleneck. For external drives, you can stage files on the internal disk first or pack small files into tar volumes.
- **Desktop app and command line.** Both use the same transfer engine, so it also works on servers.

**Limitations**

- **Most providers have not been tested with real accounts.** Listing, download, resume and incremental sync were tested on a real Qiniu account. The other providers have only been run against a local mock server. Try a test bucket first, especially before deleting or moving files.
- **Security warnings on install.** Builds are not notarized by Apple or code-signed for Windows, so you have to allow the app manually the first time. See [Install](#install).
- **No preview or editing.** Images, videos and text files must be downloaded to be viewed.
- **Sync is manual and one-way.** There is no scheduler, two-way sync or mounting as a local drive.
- **Strict content verification is Qiniu-only.** Other providers are checked by file size.
- **Hardware and network still set the ceiling.** If the target disk writes slowly, more concurrency will not help.
- **Limited architectures.** Windows and Linux builds are x64 only. macOS has Apple silicon and Intel builds.
- **Some error details are in Chinese only**, whichever interface language you choose.

## Install

Download the file for your system from [Releases](https://github.com/luckySpro/bucketferry/releases/latest):

| System | Desktop app | Command line |
| --- | --- | --- |
| Windows x64 | `BucketFerry_*_x64-setup.exe` | `bucketferry-*-x86_64-pc-windows-msvc.exe` |
| macOS (Apple silicon) | `BucketFerry_*_aarch64.dmg` | `bucketferry-*-aarch64-apple-darwin` |
| macOS (Intel) | `BucketFerry_*_x64.dmg` | `bucketferry-*-x86_64-apple-darwin` |
| Linux x64 | `.AppImage`, `.deb` or `.rpm` | `bucketferry-*-x86_64-unknown-linux-gnu` |

- **macOS** says it cannot verify the developer on first launch. Click "Done", then open System Settings → Privacy & Security and click "Open Anyway" at the bottom. Versions up to v0.2.0 are unsigned and are reported as damaged; run `xattr -cr /Applications/BucketFerry.app` first.
- **Windows** may show a SmartScreen prompt. Click "More info", then "Run anyway".

## Supported providers

| Provider | API | Notes |
| --- | --- | --- |
| Qiniu Kodo | Native | Public and private cloud |
| Alibaba Cloud OSS | Native V4 signature | For accounts opened after 2025-03-20, buckets in mainland China need a custom domain (an Alibaba Cloud restriction) |
| Tencent Cloud COS | Native signature | `-APPID` is added automatically when creating a bucket |
| Amazon S3 | SigV4 | Global and China regions |
| Huawei Cloud OBS, Volcengine TOS, Baidu AI Cloud BOS | S3-compatible | |
| Cloudflare R2, Google Cloud Storage, Backblaze B2, Wasabi, DigitalOcean Spaces, MinIO | S3-compatible | Google Cloud needs an HMAC key |
| Other S3-compatible storage | S3-compatible | Enter the endpoint yourself |

Bucket regions are detected automatically.

## Features

- **Accounts**: several accounts side by side. Sub-accounts that cannot list all buckets can name a bucket directly.
- **Files**: bucket list, folder browsing, filter by prefix, new folders and buckets, drag-and-drop upload, signed links.
- **Batch operations**: delete, move, copy, rename (folders included), change storage class, restore archived files.
- **Downloads**: single files, whole folders, or a list of keys (one per line, or CSV). Large files are split into parallel ranges. Speed limits are available.
- **Save modes**: save directly, stage on the internal disk and move later, or pack small files into tar volumes.
- **Transfers**: progress and speed, searchable manifest, failures grouped by reason with retry, CSV export, local file verification, incremental sync.
- **Uploads**: files and folders, multipart upload, resume, incremental upload.
- **Updates**: signed in-app updates.

## Command line

```sh
export BUCKETFERRY_AK=... BUCKETFERRY_SK=...
bucketferry buckets
bucketferry download my-bucket photos/ -d ~/Downloads/photos --max-concurrency 512
bucketferry download my-bucket --keys-file keys.csv -d ~/Downloads/list
bucketferry tasks                # list jobs and their ids
bucketferry resume <id>          # continue after an interruption
bucketferry sync <id>            # incremental sync
bucketferry verify <id>          # check local files and re-queue missing or damaged ones
bucketferry diag <id>            # find out whether the disk or the network is slow
bucketferry upload my-bucket ./dir --prefix backup/
```

The default provider is Qiniu. Choose another with `--provider` and `--region`:

```sh
bucketferry --provider aliyun  --region cn-hangzhou  buckets
bucketferry --provider tencent --region ap-guangzhou download photos-1250000000 2024/ -d ~/Downloads/2024
bucketferry --provider aws     --region us-east-1    upload my-bucket ./dir --prefix backup/
```

Use `--uc-url` for a Qiniu private cloud, and `--s3-endpoint` / `--region` for other S3-compatible storage.

## Development

```sh
npm ci --prefix web
cargo test --workspace                       # all tests, including end-to-end against a mock server
npm --prefix web run dev                     # preview the interface in a browser with demo data
cd src-tauri && npx --prefix ../web tauri dev
```

The plan, decisions and release notes for maintainers are in the [Chinese README](README.md#开发) and `docs/v1/`.

## License

Apache-2.0
