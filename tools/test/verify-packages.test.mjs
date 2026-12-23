import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import {
  buildProvenance,
  formatSha256Sums,
  inspectArtifactContent,
  inspectPeBinary,
  validateBundleDir,
  verifySha256Sums,
} from "../verify-packages.mjs";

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
