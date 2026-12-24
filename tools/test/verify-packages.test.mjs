import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  buildProvenance,
  evaluateSourceProvenance,
  formatSha256Sums,
  getPlatformSpecs,
  inspectArtifactContent,
  inspectMachOBinary,
  inspectPeBinary,
  readGitMetadata,
  validateBundleDir,
  verifySha256Sums,
} from "../verify-packages.mjs";

const VERIFY_CLI = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../verify-packages.mjs");

function makeTempDir(tag) {
  return fs.mkdtempSync(path.join(os.tmpdir(), `whatgrew-pkg-test-${tag}-`));
}

function writeFileWithMtime(filePath, content, mtimeMs = null) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, content);
  if (mtimeMs !== null) {
    const secs = mtimeMs / 1000;
    fs.utimesSync(filePath, secs, secs);
  }
}

function buildMinimalPe({ machine = 0x14c, pePlus = false, overlay = Buffer.alloc(0) } = {}) {
  const peOff = 0x40;
  const optSize = pePlus ? 0xf0 : 0xe0;
  const secOff = peOff + 24 + optSize;
  const headersEnd = Math.ceil((secOff + 40) / 512) * 512;
  const textRawSize = 512;
  const file = Buffer.alloc(headersEnd + textRawSize + overlay.length);
  file.write("MZ", 0, "ascii");
  file.writeUInt32LE(peOff, 0x3c);
  file.write("PE\0\0", peOff, "ascii");
  file.writeUInt16LE(machine, peOff + 4);
  file.writeUInt16LE(1, peOff + 6); // numberOfSections
  file.writeUInt16LE(optSize, peOff + 20);
  const optOff = peOff + 24;
  file.writeUInt16LE(pePlus ? 0x20b : 0x10b, optOff);
  file.writeUInt16LE(2, optOff + 68); // IMAGE_SUBSYSTEM_WINDOWS_GUI
  // Single .text section
  file.write(".text", secOff, "ascii");
  file.writeUInt32LE(textRawSize, secOff + 16); // SizeOfRawData
  file.writeUInt32LE(headersEnd, secOff + 20); // PointerToRawData
  if (overlay.length > 0) {
    overlay.copy(file, headersEnd + textRawSize);
  }
  return file;
}

function buildMinimalNsisInstaller({ stubMachine = 0x14c, payloadSize = 64, headerSize = 32, truncateBy = 0 } = {}) {
  const totalFollowing = 28 + payloadSize;
  const overlay = Buffer.alloc(Math.max(0, totalFollowing - truncateBy));
  if (overlay.length >= 28) {
    overlay.writeUInt32LE(0, 0); // flags
    overlay.writeUInt32LE(0xdeadbeef, 4); // siginfo
    overlay.write("NullsoftInst", 8, "ascii");
    overlay.writeUInt32LE(headerSize, 20);
    overlay.writeUInt32LE(totalFollowing, 24);
  }
  return buildMinimalPe({ machine: stubMachine, pePlus: stubMachine === 0x8664, overlay });
}

function makeArMember(name, payload) {
  const header = Buffer.alloc(60, 0x20);
  header.write(name, 0, "ascii");
  header.write("0", 16, "ascii");
  header.write("0", 28, "ascii");
  header.write("0", 34, "ascii");
  header.write("100644", 40, "ascii");
  header.write(String(payload.length), 48, "ascii");
  header.write("`\n", 58, "ascii");
  const pad = payload.length % 2 === 1 ? Buffer.from("\n", "ascii") : Buffer.alloc(0);
  return Buffer.concat([header, payload, pad]);
}

function buildMinimalDeb({ versionText = "2.0\n", controlMagic = [0x1f, 0x8b], dataMagic = [0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00], omitData = false } = {}) {
  const parts = [
    Buffer.from("!<arch>\n", "ascii"),
    makeArMember("debian-binary", Buffer.from(versionText, "ascii")),
    makeArMember("control.tar.gz", Buffer.concat([Buffer.from(controlMagic), Buffer.alloc(16)])),
  ];
  if (!omitData) {
    parts.push(makeArMember("data.tar.xz", Buffer.concat([Buffer.from(dataMagic), Buffer.alloc(16)])));
  }
  return Buffer.concat(parts);
}

function buildMinimalAppImage({ machine = 0x3e, includeAi2 = true, includeSquashfs = true } = {}) {
  const header = Buffer.alloc(256);
  header.write("\x7fELF", 0, "latin1");
  header[4] = 2; // ELFCLASS64
  header[5] = 1; // little-endian
  header[6] = 1; // EV_CURRENT
  if (includeAi2) {
    header[8] = 0x41;
    header[9] = 0x49;
    header[10] = 0x02;
  }
  header.writeUInt16LE(2, 16); // ET_EXEC
  header.writeUInt16LE(machine, 18); // EM_X86_64
  header.writeUInt32LE(1, 20); // e_version
  header.writeBigUInt64LE(64n, 32); // e_phoff
  header.writeUInt16LE(56, 54); // e_phentsize
  header.writeUInt16LE(1, 56); // e_phnum
  if (!includeSquashfs) return header;
  const sqsh = Buffer.alloc(64);
  sqsh.write("hsqs", 0, "ascii");
  return Buffer.concat([header, sqsh]);
}

function buildMinimalDmg({ version = 4, headerSize = 512, badXmlBounds = false, signature = "koly" } = {}) {
  const dataFork = Buffer.alloc(512, 0xaa);
  const xml = Buffer.from("<?xml version=\"1.0\"?><plist></plist>", "utf8");
  const koly = Buffer.alloc(512);
  koly.write(signature, 0, "ascii");
  koly.writeUInt32BE(version, 4);
  koly.writeUInt32BE(headerSize, 8);
  koly.writeBigUInt64BE(0n, 24); // dataForkOffset
  koly.writeBigUInt64BE(BigInt(dataFork.length), 32); // dataForkLength
  koly.writeBigUInt64BE(BigInt(dataFork.length), 216); // xmlOffset
  koly.writeBigUInt64BE(BigInt(badXmlBounds ? xml.length + 512 : xml.length), 224); // xmlLength
  return Buffer.concat([dataFork, xml, koly]);
}

function buildFixturePayload(format) {
  switch (format) {
    case "nsis":
      return buildMinimalNsisInstaller();
    case "deb":
      return buildMinimalDeb();
    case "appimage":
      return buildMinimalAppImage();
    case "dmg":
      return buildMinimalDmg();
    default:
      throw new Error(`Unknown format ${format}`);
  }
}

test("validates expected artifacts across Windows, Linux, and macOS layouts", () => {
  const cases = [
    {
      platform: "windows-x64",
      files: [{ rel: "nsis/WhatGrew_0.1.0_x64-setup.exe", format: "nsis" }],
      formats: ["nsis"],
    },
    {
      platform: "linux-x64",
      files: [
        { rel: "deb/WhatGrew_0.1.0_amd64.deb", format: "deb" },
        { rel: "appimage/WhatGrew_0.1.0_amd64.AppImage", format: "appimage" },
      ],
      formats: ["deb", "appimage"],
    },
    {
      platform: "macos-arm64",
      files: [{ rel: "dmg/WhatGrew_0.1.0_aarch64.dmg", format: "dmg" }],
      formats: ["dmg"],
    },
    {
      platform: "macos-x64",
      files: [{ rel: "dmg/WhatGrew_0.1.0_x64.dmg", format: "dmg" }],
      formats: ["dmg"],
    },
  ];

  for (const tc of cases) {
    const dir = makeTempDir(tc.platform);
    try {
      const now = Date.now();
      for (const item of tc.files) {
        writeFileWithMtime(path.join(dir, item.rel), buildFixturePayload(item.format), now);
      }
      const res = validateBundleDir({ bundleDir: dir, platform: tc.platform, minMtimeMs: now - 1000 });
      assert.equal(res.ok, true);
      assert.deepEqual(
        res.artifacts.map((a) => a.format),
        tc.formats,
      );
      for (const art of res.artifacts) {
        assert.match(art.sha256, /^[0-9a-f]{64}$/);
        assert.ok(art.sizeBytes > 0);
        assert.equal(art.contentEvidence.formatVerified, true);
        // Payload architecture is never inferred from the filename alone.
        assert.equal(art.contentEvidence.payloadArch, "unverified");
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }
});

test("rejects renamed text, truncated headers, and wrong container formats on every platform", () => {
  // Exact Codex reproduction: 16 ASCII bytes "not an installer" renamed to NSIS exe.
  const reproDir = makeTempDir("codex-repro");
  try {
    writeFileWithMtime(
      path.join(reproDir, "nsis/WhatGrew_0.1.0_x64-setup.exe"),
      Buffer.from("not an installer", "ascii"),
    );
    assert.throws(
      () => validateBundleDir({ bundleDir: reproDir, platform: "windows-x64" }),
      /Invalid PE\/NSIS|not a PE executable|too small/i,
    );
  } finally {
    fs.rmSync(reproDir, { recursive: true, force: true });
  }

  const badCases = [
    ["windows-pe-without-nsis", "nsis", buildMinimalPe({ machine: 0x8664, pePlus: true })],
    ["windows-nsis-truncated-payload", "nsis", buildMinimalNsisInstaller({ truncateBy: 16 })],
    ["windows-nsis-bad-header-len", "nsis", buildMinimalNsisInstaller({ headerSize: 4 })],
    ["windows-renamed-dmg", "nsis", buildMinimalDmg()],
    ["windows-truncated-mz", "nsis", Buffer.from("MZ\x90\x00", "binary")],
    ["deb-text", "deb", Buffer.from("not a deb package", "ascii")],
    ["deb-bad-version", "deb", buildMinimalDeb({ versionText: "3.0\n" })],
    ["deb-missing-data", "deb", buildMinimalDeb({ omitData: true })],
    ["deb-bad-control-magic", "deb", buildMinimalDeb({ controlMagic: [0x00, 0x00] })],
    ["deb-truncated", "deb", buildMinimalDeb().subarray(0, 80)],
    ["appimage-text", "appimage", Buffer.from("not an appimage", "ascii")],
    ["appimage-plain-elf", "appimage", buildMinimalAppImage({ includeAi2: false })],
    ["appimage-no-squashfs", "appimage", buildMinimalAppImage({ includeSquashfs: false })],
    ["appimage-truncated-elf", "appimage", buildMinimalAppImage().subarray(0, 32)],
    ["dmg-text", "dmg", Buffer.from("not a dmg image", "ascii")],
    ["dmg-bad-signature", "dmg", buildMinimalDmg({ signature: "nope" })],
    ["dmg-bad-version", "dmg", buildMinimalDmg({ version: 2 })],
    ["dmg-bad-xml-bounds", "dmg", buildMinimalDmg({ badXmlBounds: true })],
    ["dmg-truncated", "dmg", Buffer.alloc(128)],
  ];

  for (const [tag, format, buf] of badCases) {
    assert.throws(
      () => inspectArtifactContent(format, buf, { expectedPlatform: format === "appimage" ? "linux-x64" : undefined }),
      Error,
      `expected rejection for ${tag}`,
    );
  }

  // Wrong ELF architecture for linux-x64 rejected.
  assert.throws(
    () => inspectArtifactContent("appimage", buildMinimalAppImage({ machine: 0xb7 }), { expectedPlatform: "linux-x64" }),
    /architecture/i,
  );
});

test("distinguishes NSIS x86 stub architecture from separately built x64 payload", () => {
  const nsisBuf = buildMinimalNsisInstaller({ stubMachine: 0x14c });
  const appBuf = buildMinimalPe({ machine: 0x8664, pePlus: true });
  const stubEvidence = inspectArtifactContent("nsis", nsisBuf);
  assert.equal(stubEvidence.stubArch, "x86");
  assert.equal(stubEvidence.payloadArch, "unverified");
  const appEvidence = inspectPeBinary(appBuf);
  assert.equal(appEvidence.arch, "x64");
  assert.equal(appEvidence.peFormat, "PE32+");
});

test("enforces companion app binary presence, freshness, header validity, and x64 architecture on Windows", () => {
  const dir = makeTempDir("win-app-bin");
  try {
    const now = Date.now();
    const installerPath = path.join(dir, "bundle/nsis/WhatGrew_0.1.0_x64-setup.exe");
    const appPath = path.join(dir, "whatgrew-desktop.exe");
    writeFileWithMtime(installerPath, buildMinimalNsisInstaller({ stubMachine: 0x14c }), now);

    // Absent companion executable when required must fail
    assert.throws(
      () =>
        validateBundleDir({
          bundleDir: path.join(dir, "bundle"),
          platform: "windows-x64",
          minMtimeMs: now - 1000,
          requireAppBinary: true,
        }),
      /--app-binary is required/i,
    );

    // Partial set: installer present, specified companion executable missing
    assert.throws(
      () =>
        validateBundleDir({
          bundleDir: path.join(dir, "bundle"),
          platform: "windows-x64",
          minMtimeMs: now - 1000,
          appBinaryPath: appPath,
          requireAppBinary: true,
        }),
      /does not exist/i,
    );

    // Partial set: companion executable present, installer missing
    writeFileWithMtime(appPath, buildMinimalPe({ machine: 0x8664, pePlus: true }), now);
    const emptyBundle = path.join(dir, "empty-bundle");
    fs.mkdirSync(emptyBundle, { recursive: true });
    assert.throws(
      () =>
        validateBundleDir({
          bundleDir: emptyBundle,
          platform: "windows-x64",
          minMtimeMs: now - 1000,
          appBinaryPath: appPath,
          requireAppBinary: true,
        }),
      /Missing bundle directory/i,
    );

    // Invalid (non-PE) companion executable
    writeFileWithMtime(appPath, Buffer.from("not an executable", "ascii"), now);
    assert.throws(
      () =>
        validateBundleDir({
          bundleDir: path.join(dir, "bundle"),
          platform: "windows-x64",
          minMtimeMs: now - 1000,
          appBinaryPath: appPath,
          requireAppBinary: true,
        }),
      /Invalid PE\/NSIS|too small|missing MZ/i,
    );

    // Wrong architecture (x86) companion executable
    writeFileWithMtime(appPath, buildMinimalPe({ machine: 0x14c, pePlus: false }), now);
    assert.throws(
      () =>
        validateBundleDir({
          bundleDir: path.join(dir, "bundle"),
          platform: "windows-x64",
          minMtimeMs: now - 1000,
          appBinaryPath: appPath,
          requireAppBinary: true,
        }),
      /Expected x64 application payload binary/i,
    );

    // Stale companion executable older than build start
    writeFileWithMtime(appPath, buildMinimalPe({ machine: 0x8664, pePlus: true }), now - 60_000);
    assert.throws(
      () =>
        validateBundleDir({
          bundleDir: path.join(dir, "bundle"),
          platform: "windows-x64",
          minMtimeMs: now - 1000,
          appBinaryPath: appPath,
          requireAppBinary: true,
        }),
      /Application binary is stale/i,
    );

    // Valid fresh set: x86 NSIS stub + fresh x64 PE32+ companion executable
    writeFileWithMtime(appPath, buildMinimalPe({ machine: 0x8664, pePlus: true }), now);
    const res = validateBundleDir({
      bundleDir: path.join(dir, "bundle"),
      platform: "windows-x64",
      minMtimeMs: now - 1000,
      appBinaryPath: appPath,
      requireAppBinary: true,
    });
    assert.equal(res.ok, true);
    assert.equal(res.artifacts[0].contentEvidence.stubArch, "x86");
    assert.equal(res.artifacts[0].contentEvidence.separateAppBinaryArch, "x64");
    assert.equal(res.artifacts[0].contentEvidence.separateAppBinaryFormat, "PE32+");
    assert.equal(res.artifacts[0].contentEvidence.payloadArch, "unverified-inside-installer-container");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("optional local read-only check of M9 Windows installer and companion exe", (t) => {
  const installerPath = path.resolve("desktop/src-tauri/target/m9-rc/release/bundle/nsis/WhatGrew_0.1.0_x64-setup.exe");
  const exePath = path.resolve("desktop/src-tauri/target/m9-rc/release/whatgrew-desktop.exe");
  const missing = [];
  if (!fs.existsSync(installerPath)) missing.push("installer");
  if (!fs.existsSync(exePath)) missing.push("companion exe");
  if (missing.length > 0) {
    t.skip(`Optional local M9 Windows artifact(s) absent (${missing.join(", ")}); CI validates freshly built artifacts with --require-app-binary`);
    return;
  }

  const installerEvidence = inspectArtifactContent("nsis", fs.readFileSync(installerPath));
  assert.equal(installerEvidence.formatVerified, true);
  assert.equal(installerEvidence.container, "pe-nsis");
  assert.equal(installerEvidence.stubArch, "x86");
  assert.equal(installerEvidence.payloadArch, "unverified");

  const appEvidence = inspectPeBinary(fs.readFileSync(exePath));
  assert.equal(appEvidence.arch, "x64");
  assert.equal(appEvidence.peFormat, "PE32+");
});

test("rejects missing, empty, stale, wrong-version, wrong-arch, and duplicate artifacts", () => {
  // Missing bundle subdir / artifact
  const emptyDir = makeTempDir("missing");
  try {
    assert.throws(
      () => validateBundleDir({ bundleDir: emptyDir, platform: "windows-x64" }),
      /Missing bundle directory/,
    );
    fs.mkdirSync(path.join(emptyDir, "nsis"), { recursive: true });
    assert.throws(
      () => validateBundleDir({ bundleDir: emptyDir, platform: "windows-x64" }),
      /Missing artifact/,
    );
  } finally {
    fs.rmSync(emptyDir, { recursive: true, force: true });
  }

  // Missing second required format on Linux
  const partialLinux = makeTempDir("linux-partial");
  try {
    writeFileWithMtime(path.join(partialLinux, "deb/WhatGrew_0.1.0_amd64.deb"), buildMinimalDeb());
    assert.throws(
      () => validateBundleDir({ bundleDir: partialLinux, platform: "linux-x64" }),
      /Missing bundle directory for format: appimage/,
    );
  } finally {
    fs.rmSync(partialLinux, { recursive: true, force: true });
  }

  // Empty file
  const zeroDir = makeTempDir("empty");
  try {
    writeFileWithMtime(path.join(zeroDir, "nsis/WhatGrew_0.1.0_x64-setup.exe"), "");
    assert.throws(
      () => validateBundleDir({ bundleDir: zeroDir, platform: "windows-x64" }),
      /Artifact is empty/,
    );
  } finally {
    fs.rmSync(zeroDir, { recursive: true, force: true });
  }

  // Stale file older than build start
  const staleDir = makeTempDir("stale");
  try {
    const oldTime = Date.now() - 60_000;
    writeFileWithMtime(path.join(staleDir, "nsis/WhatGrew_0.1.0_x64-setup.exe"), buildMinimalNsisInstaller(), oldTime);
    assert.throws(
      () =>
        validateBundleDir({
          bundleDir: staleDir,
          platform: "windows-x64",
          minMtimeMs: oldTime + 10_000,
        }),
      /Artifact is stale/,
    );
  } finally {
    fs.rmSync(staleDir, { recursive: true, force: true });
  }

  // Wrong version
  const badVer = makeTempDir("ver");
  try {
    writeFileWithMtime(path.join(badVer, "nsis/WhatGrew_0.2.0_x64-setup.exe"), buildMinimalNsisInstaller());
    assert.throws(
      () => validateBundleDir({ bundleDir: badVer, platform: "windows-x64" }),
      /Unexpected artifact/,
    );
  } finally {
    fs.rmSync(badVer, { recursive: true, force: true });
  }

  // Wrong architecture
  const badArch = makeTempDir("arch");
  try {
    writeFileWithMtime(path.join(badArch, "dmg/WhatGrew_0.1.0_x64.dmg"), buildMinimalDmg());
    assert.throws(
      () => validateBundleDir({ bundleDir: badArch, platform: "macos-arm64" }),
      /Unexpected artifact/,
    );
  } finally {
    fs.rmSync(badArch, { recursive: true, force: true });
  }

  // Duplicate artifact in nested subdir
  const dupDir = makeTempDir("dup");
  try {
    writeFileWithMtime(path.join(dupDir, "nsis/WhatGrew_0.1.0_x64-setup.exe"), buildMinimalNsisInstaller());
    writeFileWithMtime(path.join(dupDir, "nsis/copy/WhatGrew_0.1.0_x64-setup.exe"), buildMinimalNsisInstaller());
    assert.throws(
      () => validateBundleDir({ bundleDir: dupDir, platform: "windows-x64" }),
      /Duplicate artifacts/,
    );
  } finally {
    fs.rmSync(dupDir, { recursive: true, force: true });
  }
});

test("generates portable SHA256SUMS and rejects corrupt, missing, duplicate, or traversal entries", () => {
  const dir = makeTempDir("sums");
  try {
    const exeName = "WhatGrew_0.1.0_x64-setup.exe";
    const validNsis = buildMinimalNsisInstaller();
    writeFileWithMtime(path.join(dir, "nsis", exeName), validNsis);
    const validated = validateBundleDir({ bundleDir: dir, platform: "windows-x64" });
    const flatDir = path.join(dir, "flat");
    fs.mkdirSync(flatDir, { recursive: true });
    fs.copyFileSync(path.join(dir, "nsis", exeName), path.join(flatDir, exeName));

    const sumsText = formatSha256Sums(validated.artifacts);
    assert.equal(sumsText.includes("/"), false);
    assert.equal(sumsText.includes("\\"), false);
    assert.equal(verifySha256Sums({ sumsText, dir: flatDir }).ok, true);

    // Duplicate entry rejected (tested while file still exists)
    assert.throws(
      () => verifySha256Sums({ sumsText: `${sumsText}${sumsText}`, dir: flatDir }),
      /Duplicate entry/,
    );

    // Corrupt artifact detection
    fs.writeFileSync(path.join(flatDir, exeName), "tampered-binary-content!");
    assert.throws(() => verifySha256Sums({ sumsText, dir: flatDir }), /SHA-256 mismatch/);

    // Missing file detection
    fs.rmSync(path.join(flatDir, exeName));
    assert.throws(() => verifySha256Sums({ sumsText, dir: flatDir }), /Missing file/);

    // Path traversal rejected
    const badDigest = validated.artifacts[0].sha256;
    assert.throws(
      () => verifySha256Sums({ sumsText: `${badDigest}  ../escape.exe\n`, dir: flatDir }),
      /Malformed line/,
    );

    // Provenance marks dirty local builds honestly and omits paths
    const prov = buildProvenance({
      platform: "windows-x64",
      target: "x86_64-pc-windows-msvc",
      gitRev: "714b3675e7ed9fc1c29ce49a40b305bec241b1cd",
      dirty: true,
      toolVersions: { node: "v22.0.0", rustc: "rustc 1.0.0", cargo: "cargo 1.0.0" },
      artifacts: validated.artifacts,
    });
    assert.equal(prov.buildKind, "dirty-local-test-only");
    assert.equal(prov.signingStatus, "unsigned-unnotarized-test-only");
    assert.equal(prov.artifacts[0].contentEvidence.stubArch, "x86");
    assert.equal(prov.artifacts[0].contentEvidence.payloadArch, "unverified");
    assert.equal(JSON.stringify(prov).includes(dir), false);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

function initTempGitRepo(tag) {
  const dir = makeTempDir(tag);
  execFileSync("git", ["init", "-q"], { cwd: dir });
  execFileSync("git", ["config", "user.name", "Test User"], { cwd: dir });
  execFileSync("git", ["config", "user.email", "test@example.invalid"], { cwd: dir });
  writeFileWithMtime(path.join(dir, "README.md"), "# temp\n");
  execFileSync("git", ["add", "README.md"], { cwd: dir });
  execFileSync("git", ["commit", "-q", "-m", "init"], { cwd: dir });
  const head = execFileSync("git", ["rev-parse", "HEAD"], { cwd: dir, encoding: "utf8" }).trim();
  return { dir, head };
}

function makeCleanEnv(overrides = {}) {
  const env = { ...process.env };
  delete env.CI;
  delete env.GITHUB_ACTIONS;
  delete env.GITHUB_SHA;
  return { ...env, ...overrides };
}

function runVerifyCli(args, { cwd, env = makeCleanEnv() }) {
  return spawnSync(process.execPath, [VERIFY_CLI, ...args], {
    cwd,
    env,
    encoding: "utf8",
  });
}

function writeLinuxBundle(bundleDir, { mtimeMs = Date.now(), includeDeb = true, includeApp = true, debBuf = null, appBuf = null, debName = "WhatGrew_0.1.0_amd64.deb", appName = "WhatGrew_0.1.0_amd64.AppImage" } = {}) {
  if (includeDeb) {
    writeFileWithMtime(path.join(bundleDir, "deb", debName), debBuf || buildMinimalDeb(), mtimeMs);
  }
  if (includeApp) {
    writeFileWithMtime(path.join(bundleDir, "appimage", appName), appBuf || buildMinimalAppImage(), mtimeMs);
  }
}

test("handles known Linux AppImage bundler helpers without weakening package validation", () => {
  const now = Date.now();

  // 1. Valid DEB + valid AppImage alongside both observed helpers (plus CLI output check)
  const bothHelpersDir = makeTempDir("linux-helpers-ok");
  const outDir = makeTempDir("linux-helpers-out");
  try {
    const bundleDir = path.join(bothHelpersDir, "bundle");
    writeLinuxBundle(bundleDir, { mtimeMs: now });
    writeFileWithMtime(path.join(bundleDir, "appimage/linuxdeploy-07333c6-x86_64.AppImage"), buildMinimalAppImage(), now);
    writeFileWithMtime(path.join(bundleDir, "appimage/linuxdeploy-plugin-appimage.AppImage"), buildMinimalAppImage(), now);

    const res = validateBundleDir({ bundleDir, platform: "linux-x64", minMtimeMs: now - 1000 });
    assert.deepEqual(
      res.artifacts.map((a) => a.fileName),
      ["WhatGrew_0.1.0_amd64.deb", "WhatGrew_0.1.0_amd64.AppImage"],
    );

    const run = runVerifyCli(
      [
        "--platform",
        "linux-x64",
        "--bundle-dir",
        bundleDir,
        "--out-dir",
        outDir,
        "--min-mtime-ms",
        String(now - 1000),
        "--target",
        "x86_64-unknown-linux-gnu",
        "--copy-artifacts",
      ],
      { cwd: outDir },
    );
    assert.equal(run.status, 0, run.stderr);
    const outFiles = fs.readdirSync(outDir).sort();
    assert.deepEqual(outFiles, [
      "SHA256SUMS",
      "WhatGrew_0.1.0_amd64.AppImage",
      "WhatGrew_0.1.0_amd64.deb",
      "provenance.json",
    ]);
    const sums = fs.readFileSync(path.join(outDir, "SHA256SUMS"), "utf8");
    assert.equal(sums.includes("linuxdeploy"), false);
    const prov = JSON.parse(fs.readFileSync(path.join(outDir, "provenance.json"), "utf8"));
    assert.deepEqual(
      prov.artifacts.map((a) => a.fileName),
      ["WhatGrew_0.1.0_amd64.deb", "WhatGrew_0.1.0_amd64.AppImage"],
    );
  } finally {
    fs.rmSync(bothHelpersDir, { recursive: true, force: true });
    fs.rmSync(outDir, { recursive: true, force: true });
  }

  // 2. Variable 7-12 char lowercase hex hash + supported nested bundler directories
  for (const relHelper of [
    "linuxdeploy-abcdef1-x86_64.AppImage",
    "linuxdeploy-0123456789ab-x86_64.AppImage",
    "WhatGrew.AppDir/linuxdeploy-07333c6-x86_64.AppImage",
    "linuxdeploy/linuxdeploy-plugin-appimage.AppImage",
    "tools/linuxdeploy-07333c6-x86_64.AppImage",
    "tools/linuxdeploy-plugin-appimage.AppImage",
    "cache/linuxdeploy-07333c6-x86_64.AppImage",
  ]) {
    const dir = makeTempDir("linux-nested-helper");
    try {
      writeLinuxBundle(dir, { mtimeMs: now });
      writeFileWithMtime(path.join(dir, "appimage", relHelper), buildMinimalAppImage(), now);
      const res = validateBundleDir({ bundleDir: dir, platform: "linux-x64", minMtimeMs: now - 1000 });
      assert.deepEqual(
        res.artifacts.map((a) => a.fileName),
        ["WhatGrew_0.1.0_amd64.deb", "WhatGrew_0.1.0_amd64.AppImage"],
        `expected helper allowed: ${relHelper}`,
      );
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }

  // 3. Only helpers and no application AppImage must fail
  const helpersOnly = makeTempDir("linux-helpers-only");
  try {
    writeLinuxBundle(helpersOnly, { mtimeMs: now, includeApp: false });
    writeFileWithMtime(path.join(helpersOnly, "appimage/linuxdeploy-07333c6-x86_64.AppImage"), buildMinimalAppImage(), now);
    writeFileWithMtime(path.join(helpersOnly, "appimage/linuxdeploy-plugin-appimage.AppImage"), buildMinimalAppImage(), now);
    assert.throws(
      () => validateBundleDir({ bundleDir: helpersOnly, platform: "linux-x64", minMtimeMs: now - 1000 }),
      /Missing artifact for format: appimage/,
    );
  } finally {
    fs.rmSync(helpersOnly, { recursive: true, force: true });
  }

  // 4. Helper-like near misses, arbitrary linuxdeploy prefixes, and unsupported nested paths must fail
  const nearMisses = [
    "linuxdeploy-x86_64.AppImage",
    "linuxdeploy-07333c-x86_64.AppImage",
    "linuxdeploy-07333c607333c-x86_64.AppImage",
    "linuxdeploy-07333C6-x86_64.AppImage",
    "linuxdeploy-07333g6-x86_64.AppImage",
    "linuxdeploy-07333c6-aarch64.AppImage",
    "linuxdeploy-07333c6-x86_64-extra.AppImage",
    "linuxdeploy-07333c6-x86_64.appimage",
    "linuxdeploy-plugin-gtk.AppImage",
    "linuxdeploy-plugin-appimage-extra.AppImage",
    "linuxdeploy-plugin-appimage.appimage",
    "linuxdeploy-WhatGrew_0.1.0_amd64.AppImage",
    "my-linuxdeploy-07333c6-x86_64.AppImage",
    "OtherApp_0.1.0_amd64.AppImage",
    "unexpected/linuxdeploy-07333c6-x86_64.AppImage",
    "tools/nested/linuxdeploy-07333c6-x86_64.AppImage",
    "WhatGrew.AppDir/nested/linuxdeploy-plugin-appimage.AppImage",
  ];
  for (const relBad of nearMisses) {
    const dir = makeTempDir("linux-near-miss");
    try {
      writeLinuxBundle(dir, { mtimeMs: now });
      writeFileWithMtime(path.join(dir, "appimage", relBad), buildMinimalAppImage(), now);
      assert.throws(
        () => validateBundleDir({ bundleDir: dir, platform: "linux-x64", minMtimeMs: now - 1000 }),
        /Unexpected artifact for appimage/,
        `expected rejection for ${relBad}`,
      );
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }

  // 5. Disguised helper name inside deb/ must fail; duplicate, wrong version, wrong arch, truncated, stale must fail
  const badBundles = [
    ["helper-in-deb", (d) => {
      writeLinuxBundle(d, { mtimeMs: now });
      writeFileWithMtime(path.join(d, "deb/linuxdeploy-07333c6-x86_64.deb"), buildMinimalDeb(), now);
    }, /Unexpected artifact for deb/],
    ["duplicate-appimage", (d) => {
      writeLinuxBundle(d, { mtimeMs: now });
      writeFileWithMtime(path.join(d, "appimage/copy/WhatGrew_0.1.0_amd64.AppImage"), buildMinimalAppImage(), now);
    }, /Duplicate artifacts/],
    ["wrong-version-appimage", (d) => {
      writeLinuxBundle(d, { mtimeMs: now, appName: "WhatGrew_0.2.0_amd64.AppImage" });
    }, /Unexpected artifact for appimage/],
    ["wrong-arch-appimage", (d) => {
      writeLinuxBundle(d, { mtimeMs: now, appBuf: buildMinimalAppImage({ machine: 0xb7 }) });
    }, /unexpected ELF architecture/i],
    ["truncated-appimage", (d) => {
      writeLinuxBundle(d, { mtimeMs: now, appBuf: buildMinimalAppImage().subarray(0, 32) });
    }, /Invalid AppImage/],
    ["stale-appimage", (d) => {
      writeLinuxBundle(d, { mtimeMs: now - 60_000 });
    }, /Artifact is stale/],
  ];
  for (const [tag, setup, pattern] of badBundles) {
    const dir = makeTempDir(`linux-${tag}`);
    try {
      setup(dir);
      assert.throws(
        () => validateBundleDir({ bundleDir: dir, platform: "linux-x64", minMtimeMs: now - 1000 }),
        pattern,
        `expected failure for ${tag}`,
      );
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }
});

test("enforces accurate Git provenance across clean CI, clean local, dirty, mismatched SHA, and output paths", () => {
  const { dir: repoDir, head } = initTempGitRepo("prov-repo");
  const bundleDir = makeTempDir("prov-bundle");
  const extOutRoot = makeTempDir("prov out spaces");
  const noGitDir = makeTempDir("prov-nogit");
  const now = Date.now();
  const wrongSha = "0".repeat(40) === head ? "1".repeat(40) : "0".repeat(40);

  try {
    writeFileWithMtime(path.join(bundleDir, "nsis/WhatGrew_0.1.0_x64-setup.exe"), buildMinimalNsisInstaller(), now);
    const appBin = path.join(bundleDir, "whatgrew-desktop.exe");
    writeFileWithMtime(appBin, buildMinimalPe({ machine: 0x8664, pePlus: true }), now);
    const baseArgs = [
      "--platform",
      "windows-x64",
      "--bundle-dir",
      bundleDir,
      "--app-binary",
      appBin,
      "--require-app-binary",
      "--min-mtime-ms",
      String(now - 1000),
      "--copy-artifacts",
    ];

    // Helper invariants: clean CI rejected if dirty or invalid SHA
    assert.throws(
      () =>
        buildProvenance({
          platform: "windows-x64",
          target: "x86_64-pc-windows-msvc",
          gitRev: head,
          dirty: true,
          ciVerified: true,
          toolVersions: {},
          artifacts: [],
        }),
      /Cannot record clean-ci-test-only/,
    );
    assert.throws(
      () =>
        evaluateSourceProvenance({
          gitMeta: { gitRev: head, gitRevValid: true, dirty: false, dirtyPaths: [], gitError: null },
          env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: "not-a-sha" }),
          requireCleanCi: true,
        }),
      /GITHUB_SHA/,
    );

    // 1. Clean CI checkout with output outside repo (path containing spaces)
    const ciOut = path.join(extOutRoot, "ci clean");
    const ciRun = runVerifyCli(
      [...baseArgs, "--out-dir", ciOut, "--require-clean-ci", "--expected-git-sha", head],
      { cwd: repoDir, env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }) },
    );
    assert.equal(ciRun.status, 0, ciRun.stderr);
    const ciProv = JSON.parse(fs.readFileSync(path.join(ciOut, "provenance.json"), "utf8"));
    assert.equal(ciProv.gitRevision, head);
    assert.equal(ciProv.dirty, false);
    assert.equal(ciProv.buildKind, "clean-ci-test-only");
    assert.equal(ciProv.signingStatus, "unsigned-unnotarized-test-only");
    assert.equal(readGitMetadata({ cwd: repoDir }).dirty, false);

    // 2. Clean local checkout (outside repo) must NOT claim clean-ci-test-only
    const localOut = path.join(extOutRoot, "local clean");
    const localRun = runVerifyCli([...baseArgs, "--out-dir", localOut], { cwd: repoDir });
    assert.equal(localRun.status, 0, localRun.stderr);
    const localProv = JSON.parse(fs.readFileSync(path.join(localOut, "provenance.json"), "utf8"));
    assert.equal(localProv.gitRevision, head);
    assert.equal(localProv.dirty, false);
    assert.equal(localProv.buildKind, "clean-local-test-only");

    // 3. Generated output during local validation inside repo does not falsely self-dirty provenance
    const insideOut = path.join(repoDir, "dist-packages");
    const insideRun = runVerifyCli([...baseArgs, "--out-dir", insideOut], { cwd: repoDir });
    assert.equal(insideRun.status, 0, insideRun.stderr);
    const insideProv = JSON.parse(fs.readFileSync(path.join(insideOut, "provenance.json"), "utf8"));
    assert.equal(insideProv.dirty, false);
    assert.equal(insideProv.buildKind, "clean-local-test-only");

    // 4. Preexisting output directory inside repo is detected as dirty (local reports dirty; CI fails before provenance)
    const preOutLocal = path.join(extOutRoot, "pre-local");
    const preLocalRun = runVerifyCli([...baseArgs, "--out-dir", preOutLocal], { cwd: repoDir });
    assert.equal(preLocalRun.status, 0, preLocalRun.stderr);
    const preLocalProv = JSON.parse(fs.readFileSync(path.join(preOutLocal, "provenance.json"), "utf8"));
    assert.equal(preLocalProv.dirty, true);
    assert.equal(preLocalProv.buildKind, "dirty-local-test-only");

    const preOutCi = path.join(extOutRoot, "pre-ci");
    const preCiRun = runVerifyCli(
      [...baseArgs, "--out-dir", preOutCi, "--require-clean-ci", "--expected-git-sha", head],
      { cwd: repoDir, env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }) },
    );
    assert.notEqual(preCiRun.status, 0);
    assert.equal(fs.existsSync(path.join(preOutCi, "provenance.json")), false);
    fs.rmSync(insideOut, { recursive: true, force: true });

    // 5. Dirty tracked source file
    fs.writeFileSync(path.join(repoDir, "README.md"), "# modified\n");
    const trackedLocal = path.join(extOutRoot, "tracked-local");
    const trackedLocalRun = runVerifyCli([...baseArgs, "--out-dir", trackedLocal], { cwd: repoDir });
    assert.equal(trackedLocalRun.status, 0, trackedLocalRun.stderr);
    assert.equal(JSON.parse(fs.readFileSync(path.join(trackedLocal, "provenance.json"), "utf8")).buildKind, "dirty-local-test-only");

    const trackedCi = path.join(extOutRoot, "tracked-ci");
    const trackedCiRun = runVerifyCli(
      [...baseArgs, "--out-dir", trackedCi, "--require-clean-ci", "--expected-git-sha", head],
      { cwd: repoDir, env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }) },
    );
    assert.notEqual(trackedCiRun.status, 0);
    assert.match(trackedCiRun.stderr, /dirty/i);
    assert.equal(fs.existsSync(path.join(trackedCi, "provenance.json")), false);
    execFileSync("git", ["checkout", "--", "README.md"], { cwd: repoDir });

    // 6. Unrelated untracked source file
    fs.writeFileSync(path.join(repoDir, "stray.txt"), "untracked\n");
    const untrackedLocal = path.join(extOutRoot, "untracked-local");
    const untrackedLocalRun = runVerifyCli([...baseArgs, "--out-dir", untrackedLocal], { cwd: repoDir });
    assert.equal(untrackedLocalRun.status, 0, untrackedLocalRun.stderr);
    assert.equal(JSON.parse(fs.readFileSync(path.join(untrackedLocal, "provenance.json"), "utf8")).dirty, true);

    const untrackedCi = path.join(extOutRoot, "untracked-ci");
    const untrackedCiRun = runVerifyCli(
      [...baseArgs, "--out-dir", untrackedCi, "--require-clean-ci", "--expected-git-sha", head],
      { cwd: repoDir, env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }) },
    );
    assert.notEqual(untrackedCiRun.status, 0);
    assert.equal(fs.existsSync(path.join(untrackedCi, "provenance.json")), false);
    fs.rmSync(path.join(repoDir, "stray.txt"));

    // 7. Missing Git metadata
    const noGitLocal = path.join(extOutRoot, "nogit-local");
    const noGitLocalRun = runVerifyCli([...baseArgs, "--out-dir", noGitLocal], { cwd: noGitDir });
    assert.equal(noGitLocalRun.status, 0, noGitLocalRun.stderr);
    const noGitProv = JSON.parse(fs.readFileSync(path.join(noGitLocal, "provenance.json"), "utf8"));
    assert.equal(noGitProv.gitRevision, "unknown");
    assert.equal(noGitProv.dirty, true);
    assert.equal(noGitProv.buildKind, "dirty-local-test-only");

    const noGitCi = path.join(extOutRoot, "nogit-ci");
    const noGitCiRun = runVerifyCli(
      [...baseArgs, "--out-dir", noGitCi, "--require-clean-ci", "--expected-git-sha", head],
      { cwd: noGitDir, env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }) },
    );
    assert.notEqual(noGitCiRun.status, 0);
    assert.equal(fs.existsSync(path.join(noGitCi, "provenance.json")), false);

    // 8. Mismatched GITHUB_SHA and invalid --expected-git-sha
    const mismatchOut = path.join(extOutRoot, "mismatch-ci");
    const mismatchRun = runVerifyCli(
      [...baseArgs, "--out-dir", mismatchOut, "--require-clean-ci", "--expected-git-sha", wrongSha],
      { cwd: repoDir, env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: wrongSha }) },
    );
    assert.notEqual(mismatchRun.status, 0);
    assert.match(mismatchRun.stderr, /does not match/i);
    assert.equal(fs.existsSync(path.join(mismatchOut, "provenance.json")), false);

    const invalidShaOut = path.join(extOutRoot, "invalid-sha");
    const invalidShaRun = runVerifyCli(
      [...baseArgs, "--out-dir", invalidShaOut, "--require-clean-ci", "--expected-git-sha", "not-a-sha"],
      { cwd: repoDir, env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }) },
    );
    assert.notEqual(invalidShaRun.status, 0);
    assert.equal(fs.existsSync(path.join(invalidShaOut, "provenance.json")), false);

    // 9. Hosted CI with output written inside repo fails post-write integrity check before writing provenance
    const ciInsideOut = path.join(repoDir, "ci-inside-output");
    const ciInsideRun = runVerifyCli(
      [...baseArgs, "--out-dir", ciInsideOut, "--require-clean-ci", "--expected-git-sha", head],
      { cwd: repoDir, env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }) },
    );
    assert.notEqual(ciInsideRun.status, 0);
    assert.match(ciInsideRun.stderr, /dirty/i);
    assert.equal(fs.existsSync(path.join(ciInsideOut, "provenance.json")), false);
  } finally {
    fs.rmSync(repoDir, { recursive: true, force: true });
    fs.rmSync(bundleDir, { recursive: true, force: true });
    fs.rmSync(extOutRoot, { recursive: true, force: true });
    fs.rmSync(noGitDir, { recursive: true, force: true });
  }
});

test("requires consistent GITHUB_ACTIONS and GITHUB_SHA for clean-ci-test-only provenance", () => {
  const { dir: repoDir, head } = initTempGitRepo("m18-prov-repo");
  const bundleDir = makeTempDir("m18-prov-bundle");
  const outRoot = makeTempDir("m18-prov-out");
  const noGitDir = makeTempDir("m18-prov-nogit");
  const conflictSha = "1".repeat(40) === head ? "2".repeat(40) : "1".repeat(40);
  const cleanMeta = { gitRev: head, gitRevValid: true, dirty: false, dirtyPaths: [], gitError: null };
  const dirtyMeta = { gitRev: head, gitRevValid: true, dirty: true, dirtyPaths: ["README.md"], gitError: null };
  const unknownMeta = { gitRev: "unknown", gitRevValid: false, dirty: true, dirtyPaths: [], gitError: "Unable to read Git HEAD revision" };
  const now = Date.now();

  try {
    writeFileWithMtime(path.join(bundleDir, "dmg/WhatGrew_0.1.0_aarch64.dmg"), buildMinimalDmg(), now);
    const dmgArgs = [
      "--platform",
      "macos-arm64",
      "--target",
      "aarch64-apple-darwin",
      "--bundle-dir",
      bundleDir,
      "--min-mtime-ms",
      String(now - 1000),
      "--copy-artifacts",
    ];

    // --- Direct unit matrix (all 15 scenarios) ---
    // 1. Clean local without CI env
    assert.deepEqual(
      evaluateSourceProvenance({ gitMeta: cleanMeta, env: makeCleanEnv() }),
      { hostedCi: false, ciVerified: false, buildKind: "clean-local-test-only" },
    );
    // 2. Dirty local
    assert.deepEqual(
      evaluateSourceProvenance({ gitMeta: dirtyMeta, env: makeCleanEnv() }),
      { hostedCi: false, ciVerified: false, buildKind: "dirty-local-test-only" },
    );
    // 3. Clean local with --require-clean-ci (Defect A)
    assert.throws(
      () => evaluateSourceProvenance({ gitMeta: cleanMeta, env: makeCleanEnv(), requireCleanCi: true }),
      /GITHUB_ACTIONS=true/,
    );
    // 4. Missing GITHUB_ACTIONS with matching CLI SHA (Defect A with CLI SHA)
    assert.throws(
      () => evaluateSourceProvenance({ gitMeta: cleanMeta, env: makeCleanEnv(), requireCleanCi: true, expectedGitSha: head }),
      /GITHUB_ACTIONS=true/,
    );
    assert.deepEqual(
      evaluateSourceProvenance({ gitMeta: cleanMeta, env: makeCleanEnv(), requireCleanCi: false, expectedGitSha: head }),
      { hostedCi: false, ciVerified: false, buildKind: "clean-local-test-only" },
    );
    // 5. GITHUB_ACTIONS=false
    assert.throws(
      () =>
        evaluateSourceProvenance({
          gitMeta: cleanMeta,
          env: makeCleanEnv({ GITHUB_ACTIONS: "false", GITHUB_SHA: head }),
          requireCleanCi: true,
          expectedGitSha: head,
        }),
      /GITHUB_ACTIONS=true/,
    );
    assert.deepEqual(
      evaluateSourceProvenance({
        gitMeta: cleanMeta,
        env: makeCleanEnv({ GITHUB_ACTIONS: "false", GITHUB_SHA: head }),
        requireCleanCi: false,
      }),
      { hostedCi: false, ciVerified: false, buildKind: "clean-local-test-only" },
    );
    // 6. GITHUB_ACTIONS=true with missing GITHUB_SHA (even with matching CLI SHA)
    assert.throws(
      () =>
        evaluateSourceProvenance({
          gitMeta: cleanMeta,
          env: makeCleanEnv({ GITHUB_ACTIONS: "true" }),
          requireCleanCi: true,
          expectedGitSha: head,
        }),
      /GITHUB_SHA/,
    );
    // 7. GITHUB_ACTIONS=true with malformed GITHUB_SHA (even with matching CLI SHA)
    for (const badEnvSha of ["not-a-sha", head.toUpperCase(), head.slice(0, 39), ` ${head} `]) {
      assert.throws(
        () =>
          evaluateSourceProvenance({
            gitMeta: cleanMeta,
            env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: badEnvSha }),
            requireCleanCi: true,
            expectedGitSha: head,
          }),
        /GITHUB_SHA/,
      );
    }
    // 8. Valid env SHA matching Git HEAD (no CLI SHA)
    assert.deepEqual(
      evaluateSourceProvenance({
        gitMeta: cleanMeta,
        env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }),
      }),
      { hostedCi: true, ciVerified: true, buildKind: "clean-ci-test-only" },
    );
    // 9. Env SHA conflicting with Git HEAD (no CLI SHA)
    assert.throws(
      () =>
        evaluateSourceProvenance({
          gitMeta: cleanMeta,
          env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: conflictSha }),
        }),
      /GITHUB_SHA/,
    );
    // 10. Env SHA conflicting with Git HEAD while CLI SHA matches HEAD (Defect B)
    assert.throws(
      () =>
        evaluateSourceProvenance({
          gitMeta: cleanMeta,
          env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: conflictSha }),
          requireCleanCi: true,
          expectedGitSha: head,
        }),
      /GITHUB_SHA/,
    );
    // 11. CLI SHA conflicting with Git HEAD while env SHA matches HEAD
    assert.throws(
      () =>
        evaluateSourceProvenance({
          gitMeta: cleanMeta,
          env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }),
          requireCleanCi: true,
          expectedGitSha: conflictSha,
        }),
      /--expected-git-sha/,
    );
    // 12. Env SHA, CLI SHA, and Git HEAD all match
    assert.deepEqual(
      evaluateSourceProvenance({
        gitMeta: cleanMeta,
        env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }),
        requireCleanCi: true,
        expectedGitSha: head,
      }),
      { hostedCi: true, ciVerified: true, buildKind: "clean-ci-test-only" },
    );
    // 13. Dirty hosted source
    assert.throws(
      () =>
        evaluateSourceProvenance({
          gitMeta: dirtyMeta,
          env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }),
          requireCleanCi: true,
          expectedGitSha: head,
        }),
      /dirty/i,
    );
    // 14. Missing Git metadata (local truthful; strict CI fails)
    assert.deepEqual(
      evaluateSourceProvenance({ gitMeta: unknownMeta, env: makeCleanEnv() }),
      { hostedCi: false, ciVerified: false, buildKind: "dirty-local-test-only" },
    );
    assert.throws(
      () =>
        evaluateSourceProvenance({
          gitMeta: unknownMeta,
          env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }),
          requireCleanCi: true,
        }),
      /Unable to read Git HEAD revision/,
    );

    // --- Spawned CLI end-to-end matrix (including Defect A, Defect B, and no-provenance-on-failure) ---
    const cliCases = [
      {
        name: "cli-clean-local-no-ci",
        cwd: repoDir,
        env: makeCleanEnv(),
        extraArgs: [],
        expectStatus: 0,
        expectKind: "clean-local-test-only",
        expectDirty: false,
      },
      {
        name: "cli-local-cli-sha-only",
        cwd: repoDir,
        env: makeCleanEnv(),
        extraArgs: ["--expected-git-sha", head],
        expectStatus: 0,
        expectKind: "clean-local-test-only",
        expectDirty: false,
      },
      {
        name: "cli-defect-a-strict-without-github-actions",
        cwd: repoDir,
        env: makeCleanEnv(),
        extraArgs: ["--require-clean-ci", "--expected-git-sha", head],
        expectStatus: 1,
        expectError: /GITHUB_ACTIONS=true/,
      },
      {
        name: "cli-github-actions-false-strict",
        cwd: repoDir,
        env: makeCleanEnv({ GITHUB_ACTIONS: "false", GITHUB_SHA: head }),
        extraArgs: ["--require-clean-ci", "--expected-git-sha", head],
        expectStatus: 1,
        expectError: /GITHUB_ACTIONS=true/,
      },
      {
        name: "cli-missing-github-sha-with-cli-sha",
        cwd: repoDir,
        env: makeCleanEnv({ GITHUB_ACTIONS: "true" }),
        extraArgs: ["--require-clean-ci", "--expected-git-sha", head],
        expectStatus: 1,
        expectError: /GITHUB_SHA/,
      },
      {
        name: "cli-malformed-github-sha-with-cli-sha",
        cwd: repoDir,
        env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: "abc123" }),
        extraArgs: ["--require-clean-ci", "--expected-git-sha", head],
        expectStatus: 1,
        expectError: /GITHUB_SHA/,
      },
      {
        name: "cli-env-sha-matches-no-cli-sha",
        cwd: repoDir,
        env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }),
        extraArgs: [],
        expectStatus: 0,
        expectKind: "clean-ci-test-only",
        expectDirty: false,
      },
      {
        name: "cli-env-sha-conflict-no-cli-sha",
        cwd: repoDir,
        env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: conflictSha }),
        extraArgs: [],
        expectStatus: 1,
        expectError: /GITHUB_SHA/,
      },
      {
        name: "cli-defect-b-env-sha-conflict-cli-sha-matches",
        cwd: repoDir,
        env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: conflictSha }),
        extraArgs: ["--require-clean-ci", "--expected-git-sha", head],
        expectStatus: 1,
        expectError: /GITHUB_SHA/,
      },
      {
        name: "cli-cli-sha-conflict-env-sha-matches",
        cwd: repoDir,
        env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }),
        extraArgs: ["--require-clean-ci", "--expected-git-sha", conflictSha],
        expectStatus: 1,
        expectError: /--expected-git-sha/,
      },
      {
        name: "cli-all-match-ci",
        cwd: repoDir,
        env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }),
        extraArgs: ["--require-clean-ci", "--expected-git-sha", head, "--runner-arch", "ARM64"],
        expectStatus: 0,
        expectKind: "clean-ci-test-only",
        expectDirty: false,
      },
      {
        name: "cli-no-git-strict",
        cwd: noGitDir,
        env: makeCleanEnv({ GITHUB_ACTIONS: "true", GITHUB_SHA: head }),
        extraArgs: ["--require-clean-ci", "--expected-git-sha", head],
        expectStatus: 1,
        expectError: /Unable to read Git HEAD revision/,
      },
    ];

    for (const tc of cliCases) {
      const outDir = path.join(outRoot, tc.name);
      const run = runVerifyCli([...dmgArgs, "--out-dir", outDir, ...tc.extraArgs], {
        cwd: tc.cwd,
        env: tc.env,
      });
      assert.equal(run.status, tc.expectStatus, `${tc.name}: stdout=${run.stdout} stderr=${run.stderr}`);
      const provPath = path.join(outDir, "provenance.json");
      if (tc.expectStatus === 0) {
        const prov = JSON.parse(fs.readFileSync(provPath, "utf8"));
        assert.equal(prov.buildKind, tc.expectKind, tc.name);
        assert.equal(prov.dirty, tc.expectDirty, tc.name);
        assert.equal(prov.signingStatus, "unsigned-unnotarized-test-only", tc.name);
      } else {
        assert.match(run.stderr, tc.expectError, tc.name);
        assert.equal(fs.existsSync(provPath), false, `${tc.name} must not write provenance.json`);
      }
    }
  } finally {
    fs.rmSync(repoDir, { recursive: true, force: true });
    fs.rmSync(bundleDir, { recursive: true, force: true });
    fs.rmSync(outRoot, { recursive: true, force: true });
    fs.rmSync(noGitDir, { recursive: true, force: true });
  }
});

function buildMinimalMachO64(cputype) {
  const buf = Buffer.alloc(64);
  buf.writeUInt32LE(0xfeedfacf, 0); // MH_MAGIC_64
  buf.writeUInt32LE(cputype, 4);
  return buf;
}

test("validates macOS Apple Silicon and Intel DMG packages, Mach-O archs, targets, and collision resistance", () => {
  const dir = makeTempDir("macos-dual-arch");
  try {
    const now = Date.now();
    const armBundle = path.join(dir, "arm-bundle");
    const intelBundle = path.join(dir, "intel-bundle");
    const armBin = path.join(dir, "whatgrew-desktop-arm64");
    const intelBin = path.join(dir, "whatgrew-desktop-x64");
    writeFileWithMtime(path.join(armBundle, "dmg/WhatGrew_0.1.0_aarch64.dmg"), buildMinimalDmg(), now);
    writeFileWithMtime(path.join(intelBundle, "dmg/WhatGrew_0.1.0_x64.dmg"), buildMinimalDmg(), now);
    writeFileWithMtime(armBin, buildMinimalMachO64(0x0100000c), now);
    writeFileWithMtime(intelBin, buildMinimalMachO64(0x01000007), now);

    // 1. Valid Apple Silicon package
    const armRes = validateBundleDir({
      bundleDir: armBundle,
      platform: "macos-arm64",
      minMtimeMs: now - 1000,
      appBinaryPath: armBin,
      requireAppBinary: true,
      target: "aarch64-apple-darwin",
      runnerArch: "ARM64",
      requireRunnerArch: true,
    });
    assert.equal(armRes.artifacts[0].contentEvidence.separateAppBinaryArch, "arm64");

    // 2. Valid Intel macOS package
    const intelRes = validateBundleDir({
      bundleDir: intelBundle,
      platform: "macos-x64",
      minMtimeMs: now - 1000,
      appBinaryPath: intelBin,
      requireAppBinary: true,
      target: "x86_64-apple-darwin",
      runnerArch: "X64",
      requireRunnerArch: true,
    });
    assert.equal(intelRes.artifacts[0].contentEvidence.separateAppBinaryArch, "x86_64");

    // 3. Wrong Mach-O architecture (ARM64 binary for Intel platform)
    assert.throws(
      () =>
        validateBundleDir({
          bundleDir: intelBundle,
          platform: "macos-x64",
          appBinaryPath: armBin,
          requireAppBinary: true,
          target: "x86_64-apple-darwin",
          runnerArch: "X64",
        }),
      /Expected x86_64 Mach-O binary/i,
    );

    // 4. Wrong target triplet
    assert.throws(
      () =>
        validateBundleDir({
          bundleDir: intelBundle,
          platform: "macos-x64",
          target: "aarch64-apple-darwin",
        }),
      /Target mismatch/i,
    );

    // 5. Architecture filename mismatch (aarch64 DMG in macos-x64)
    assert.throws(
      () =>
        validateBundleDir({
          bundleDir: armBundle,
          platform: "macos-x64",
          target: "x86_64-apple-darwin",
        }),
      /Unexpected artifact/i,
    );

    // 6. Distinct filenames across Apple Silicon and Intel specs (no collision)
    const armSpec = getPlatformSpecs("macos-arm64")[0].match;
    const intelSpec = getPlatformSpecs("macos-x64")[0].match;
    assert.ok(armSpec.test("WhatGrew_0.1.0_aarch64.dmg"));
    assert.ok(!intelSpec.test("WhatGrew_0.1.0_aarch64.dmg"));
    assert.ok(intelSpec.test("WhatGrew_0.1.0_x64.dmg"));
    assert.ok(!armSpec.test("WhatGrew_0.1.0_x64.dmg"));

    // 7. Missing installer
    const emptyMac = path.join(dir, "empty-mac");
    fs.mkdirSync(path.join(emptyMac, "dmg"), { recursive: true });
    assert.throws(
      () => validateBundleDir({ bundleDir: emptyMac, platform: "macos-x64" }),
      /Missing artifact/i,
    );

    // 8. Stale package
    assert.throws(
      () =>
        validateBundleDir({
          bundleDir: intelBundle,
          platform: "macos-x64",
          minMtimeMs: now + 60_000,
        }),
      /stale/i,
    );

    // 9. Missing native runner architecture evidence
    assert.throws(
      () =>
        validateBundleDir({
          bundleDir: intelBundle,
          platform: "macos-x64",
          requireRunnerArch: true,
        }),
      /Missing native runner architecture evidence/i,
    );

    // 10. Invalid provenance (mismatched target rejected)
    assert.throws(
      () =>
        buildProvenance({
          platform: "macos-x64",
          target: "aarch64-apple-darwin",
          gitRev: "0".repeat(40),
          dirty: false,
          ciVerified: true,
          toolVersions: {},
          artifacts: intelRes.artifacts,
        }),
      /Target mismatch/i,
    );

    // Fat/universal Mach-O sanity check
    const fat = Buffer.alloc(48);
    fat.writeUInt32BE(0xcafebabe, 0);
    fat.writeUInt32BE(2, 4);
    fat.writeUInt32BE(0x01000007, 8);
    fat.writeUInt32BE(0x0100000c, 28);
    assert.deepEqual(inspectMachOBinary(fat).archs, ["x86_64", "arm64"]);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
