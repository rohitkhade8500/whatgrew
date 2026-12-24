import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const EXPECTED_VERSION = "0.1.0";
export const EXPECTED_IDENTIFIER = "dev.whatgrew.desktop";
export const EXPECTED_PRODUCT = "WhatGrew";

const PE_MACHINES = new Map([
  [0x014c, "x86"],
  [0x8664, "x64"],
  [0xaa64, "arm64"],
]);

const ELF_MACHINES = new Map([
  [0x03, "x86"],
  [0x3e, "x64"],
  [0xb7, "arm64"],
]);

const COMPRESSED_TAR_MAGICS = [
  { ext: ".tar.gz", bytes: [0x1f, 0x8b] },
  { ext: ".tar.xz", bytes: [0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00] },
  { ext: ".tar.zst", bytes: [0x28, 0xb5, 0x2f, 0xfd] },
  { ext: ".tar.bz2", bytes: [0x42, 0x5a, 0x68] },
  { ext: ".tar", bytes: null },
];

const GIT_SHA_RE = /^[0-9a-f]{40}$/;

// Narrow allowlist for Tauri's downloaded Linux x64 AppImage bundler helpers.
// Variable build hashes are tightly constrained to 7-12 lowercase hex chars.
const LINUX_APPIMAGE_HELPER_PATTERNS = [
  /^linuxdeploy-[0-9a-f]{7,12}-x86_64\.AppImage$/,
  /^linuxdeploy-plugin-appimage\.AppImage$/,
];

const LINUX_APPIMAGE_HELPER_DIRS = new Set([
  "",
  "WhatGrew.AppDir",
  "linuxdeploy",
  "tools",
  "cache",
]);

function isKnownLinuxAppImageHelper({ platform, format, subdirPath, filePath }) {
  if (platform !== "linux-x64" || format !== "appimage") return false;
  const rel = path.relative(subdirPath, filePath).split(path.sep).join("/");
  if (!rel || rel.startsWith("..") || path.isAbsolute(rel)) return false;
  const slashIdx = rel.lastIndexOf("/");
  const parentDir = slashIdx === -1 ? "" : rel.slice(0, slashIdx);
  const fileName = slashIdx === -1 ? rel : rel.slice(slashIdx + 1);
  if (!LINUX_APPIMAGE_HELPER_DIRS.has(parentDir)) return false;
  return LINUX_APPIMAGE_HELPER_PATTERNS.some((re) => re.test(fileName));
}

export function isValidGitSha(sha) {
  return typeof sha === "string" && GIT_SHA_RE.test(sha);
}

/**
 * Expected Tauri bundle outputs per platform and native runner architecture.
 * Filename expectations are checked separately from container content evidence.
 */
export function getPlatformSpecs(platform, version = EXPECTED_VERSION) {
  const escaped = version.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  switch (platform) {
    case "windows-x64":
      return [
        {
          format: "nsis",
          subdir: "nsis",
          ext: ".exe",
          match: new RegExp(`^${EXPECTED_PRODUCT}_${escaped}_x64-setup\\.exe$`),
        },
      ];
    case "linux-x64":
      return [
        {
          format: "deb",
          subdir: "deb",
          ext: ".deb",
          match: new RegExp(`^${EXPECTED_PRODUCT}_${escaped}_amd64\\.deb$`),
        },
        {
          format: "appimage",
          subdir: "appimage",
          ext: ".AppImage",
          match: new RegExp(`^${EXPECTED_PRODUCT}_${escaped}_amd64\\.AppImage$`),
        },
      ];
    case "macos-arm64":
      return [
        {
          format: "dmg",
          subdir: "dmg",
          ext: ".dmg",
          match: new RegExp(`^${EXPECTED_PRODUCT}_${escaped}_aarch64\\.dmg$`),
        },
      ];
    case "macos-x64":
      return [
        {
          format: "dmg",
          subdir: "dmg",
          ext: ".dmg",
          match: new RegExp(`^${EXPECTED_PRODUCT}_${escaped}_x64\\.dmg$`),
        },
      ];
    default:
      throw new Error(`Unsupported package platform: ${platform}`);
  }
}

/**
 * Parses a Windows PE/COFF binary header read-only without executing it.
 */
export function inspectPeBinary(buf) {
  if (!Buffer.isBuffer(buf) || buf.length < 64) {
    throw new Error("Invalid PE/NSIS artifact: file is too small to be a PE executable");
  }
  if (buf[0] !== 0x4d || buf[1] !== 0x5a) {
    throw new Error("Invalid PE/NSIS artifact: missing MZ header (not a PE executable)");
  }
  const peOff = buf.readUInt32LE(0x3c);
  if (peOff < 64 || peOff + 24 > buf.length) {
    throw new Error("Invalid PE/NSIS artifact: truncated or invalid PE header offset");
  }
  if (buf.toString("ascii", peOff, peOff + 4) !== "PE\0\0") {
    throw new Error("Invalid PE/NSIS artifact: missing PE signature");
  }
  const machine = buf.readUInt16LE(peOff + 4);
  const numSections = buf.readUInt16LE(peOff + 6);
  const optSize = buf.readUInt16LE(peOff + 20);
  const optOff = peOff + 24;
  if (numSections === 0 || numSections > 96) {
    throw new Error("Invalid PE/NSIS artifact: invalid PE section count");
  }
  if (optSize < 96 || optOff + optSize > buf.length) {
    throw new Error("Invalid PE/NSIS artifact: truncated PE optional header");
  }
  const optMagic = buf.readUInt16LE(optOff);
  if (optMagic !== 0x10b && optMagic !== 0x20b) {
    throw new Error("Invalid PE/NSIS artifact: unsupported PE optional header magic");
  }
  const subsystem = buf.readUInt16LE(optOff + 68);
  const secOff = optOff + optSize;
  const secEnd = secOff + numSections * 40;
  if (secEnd > buf.length) {
    throw new Error("Invalid PE/NSIS artifact: truncated PE section table");
  }

  let overlayOffset = secEnd;
  for (let i = 0; i < numSections; i += 1) {
    const entry = secOff + i * 40;
    const rawSize = buf.readUInt32LE(entry + 16);
    const rawPtr = buf.readUInt32LE(entry + 20);
    if (rawSize === 0) continue;
    const end = rawPtr + rawSize;
    if (end > buf.length || end < rawPtr) {
      throw new Error("Invalid PE/NSIS artifact: section extends beyond end of file");
    }
    if (end > overlayOffset) {
      overlayOffset = end;
    }
  }

  // Optional header IMAGE_DIRECTORY_ENTRY_SECURITY (index 4) holds raw file offset + size.
  const dataDirStart = optMagic === 0x20b ? optOff + 112 : optOff + 96;
  const numRvaAndSizes = buf.readUInt32LE(dataDirStart - 4);
  let peCertificateTablePresent = false;
  if (numRvaAndSizes > 4 && dataDirStart + 40 <= optOff + optSize) {
    const certOff = buf.readUInt32LE(dataDirStart + 32);
    const certSize = buf.readUInt32LE(dataDirStart + 36);
    if (certOff > 0 && certSize > 0 && certOff + certSize <= buf.length) {
      peCertificateTablePresent = true;
    }
  }

  return {
    peFormat: optMagic === 0x20b ? "PE32+" : "PE32",
    machine,
    arch: PE_MACHINES.get(machine) || `unknown-0x${machine.toString(16)}`,
    subsystem,
    numSections,
    overlayOffset,
    overlaySize: buf.length - overlayOffset,
    peCertificateTablePresent,
  };
}

/**
 * Validates a Windows NSIS installer PE container and its NullsoftInst firstheader.
 * Does NOT reject an x86 bootstrapper stub for an x64 application payload, and does
 * NOT infer payload architecture from the filename.
 */
export function inspectNsisInstaller(buf) {
  const pe = inspectPeBinary(buf);
  const magic = Buffer.from("NullsoftInst", "ascii");
  if (pe.overlaySize < 28) {
    throw new Error("Invalid PE/NSIS artifact: missing NSIS overlay payload");
  }

  let firstHeaderOff = -1;
  const alignedStart = Math.ceil(pe.overlayOffset / 512) * 512;
  const candidates = [pe.overlayOffset];
  for (let off = alignedStart; off <= Math.min(buf.length - 28, pe.overlayOffset + 4096); off += 512) {
    if (off !== pe.overlayOffset) candidates.push(off);
  }
  for (const off of candidates) {
    if (off + 28 > buf.length) break;
    if (buf.readUInt32LE(off + 4) === 0xdeadbeef && buf.subarray(off + 8, off + 20).equals(magic)) {
      firstHeaderOff = off;
      break;
    }
  }
  if (firstHeaderOff === -1) {
    throw new Error("Invalid PE/NSIS artifact: missing NullsoftInst header signature");
  }

  const lengthOfHeader = buf.readUInt32LE(firstHeaderOff + 20);
  const lengthOfFollowing = buf.readUInt32LE(firstHeaderOff + 24);
  if (lengthOfHeader < 28 || lengthOfFollowing < lengthOfHeader) {
    throw new Error("Invalid PE/NSIS artifact: malformed NSIS header lengths");
  }
  if (firstHeaderOff + lengthOfFollowing > buf.length) {
    throw new Error("Invalid PE/NSIS artifact: truncated NSIS installer payload");
  }

  return {
    formatVerified: true,
    container: "pe-nsis",
    peFormat: pe.peFormat,
    stubArch: pe.arch,
    payloadArch: "unverified",
    nsisHeaderBytes: lengthOfHeader,
    nsisPayloadBytes: lengthOfFollowing,
    peCertificateTablePresent: pe.peCertificateTablePresent,
  };
}

function hasMagicPrefix(buf, bytes) {
  if (!bytes) return buf.length >= 512;
  if (buf.length < bytes.length) return false;
  for (let i = 0; i < bytes.length; i += 1) {
    if (buf[i] !== bytes[i]) return false;
  }
  return true;
}

function matchTarMember(name, prefix, payload) {
  for (const spec of COMPRESSED_TAR_MAGICS) {
    if (name === `${prefix}${spec.ext}`) {
      if (!hasMagicPrefix(payload, spec.bytes)) {
        throw new Error(`Invalid Debian package: ${name} has invalid archive header`);
      }
      return true;
    }
  }
  return false;
}

/**
 * Validates a Debian binary package (`ar` container, debian-binary 2.0, control.tar*, data.tar*).
 */
export function inspectDebPackage(buf) {
  const arMagic = "!<arch>\n";
  if (!Buffer.isBuffer(buf) || buf.length < 8 || buf.toString("ascii", 0, 8) !== arMagic) {
    throw new Error("Invalid Debian package: missing ar archive signature");
  }

  const members = [];
  let offset = 8;
  while (offset < buf.length) {
    if (offset + 60 > buf.length) {
      throw new Error("Invalid Debian package: truncated ar member header");
    }
    const terminator = buf.toString("ascii", offset + 58, offset + 60);
    if (terminator !== "`\n") {
      throw new Error("Invalid Debian package: malformed ar member header terminator");
    }
    const rawName = buf.toString("ascii", offset, offset + 16).trim();
    const name = rawName.endsWith("/") ? rawName.slice(0, -1) : rawName;
    const rawSize = buf.toString("ascii", offset + 48, offset + 58).trim();
    if (!/^[0-9]+$/.test(rawSize)) {
      throw new Error("Invalid Debian package: malformed ar member size");
    }
    const size = Number(rawSize);
    const dataStart = offset + 60;
    const dataEnd = dataStart + size;
    if (!Number.isSafeInteger(size) || dataEnd > buf.length) {
      throw new Error("Invalid Debian package: truncated ar member payload");
    }
    members.push({ name, payload: buf.subarray(dataStart, dataEnd) });
    offset = dataEnd + (size % 2);
  }

  if (members.length < 3) {
    throw new Error("Invalid Debian package: missing required members (debian-binary, control.tar*, data.tar*)");
  }
  if (members[0].name !== "debian-binary" || members[0].payload.toString("ascii").trim() !== "2.0") {
    throw new Error("Invalid Debian package: debian-binary member must be version 2.0");
  }
  if (!matchTarMember(members[1].name, "control", members[1].payload)) {
    throw new Error("Invalid Debian package: second member must be control.tar*");
  }
  if (!matchTarMember(members[2].name, "data", members[2].payload)) {
    throw new Error("Invalid Debian package: third member must be data.tar*");
  }

  return {
    formatVerified: true,
    container: "deb-ar",
    debianFormat: "2.0",
    members: members.map((m) => m.name),
    payloadArch: "unverified",
  };
}

/**
 * Validates a Linux AppImage Type 2 binary (ELF header, AI\x02 magic, arch, embedded SquashFS).
 */
export function inspectAppImage(buf, expectedPlatform = null) {
  if (!Buffer.isBuffer(buf) || buf.length < 64) {
    throw new Error("Invalid AppImage: file is too small to be an ELF binary");
  }
  if (buf[0] !== 0x7f || buf[1] !== 0x45 || buf[2] !== 0x4c || buf[3] !== 0x46) {
    throw new Error("Invalid AppImage: missing ELF magic");
  }
  const eiClass = buf[4];
  const eiData = buf[5];
  if ((eiClass !== 1 && eiClass !== 2) || (eiData !== 1 && eiData !== 2)) {
    throw new Error("Invalid AppImage: unsupported ELF class or endianness");
  }
  if (buf[8] !== 0x41 || buf[9] !== 0x49 || buf[10] !== 0x02) {
    throw new Error("Invalid AppImage: missing AppImage Type 2 magic (AI\\x02)");
  }

  const readU16 = (off) => (eiData === 1 ? buf.readUInt16LE(off) : buf.readUInt16BE(off));
  const readU32 = (off) => (eiData === 1 ? buf.readUInt32LE(off) : buf.readUInt32BE(off));
  const readU64 = (off) => (eiData === 1 ? buf.readBigUInt64LE(off) : buf.readBigUInt64BE(off));

  const eType = readU16(16);
  const eMachine = readU16(18);
  if (eType !== 2 && eType !== 3) {
    throw new Error("Invalid AppImage: ELF type must be executable or shared object");
  }
  const runtimeArch = ELF_MACHINES.get(eMachine) || `unknown-0x${eMachine.toString(16)}`;
  if (expectedPlatform === "linux-x64" && runtimeArch !== "x64") {
    throw new Error(`Invalid AppImage: unexpected ELF architecture (${runtimeArch}); expected x64`);
  }

  const fileSize = BigInt(buf.length);
  const phOff = eiClass === 2 ? readU64(32) : BigInt(readU32(28));
  const shOff = eiClass === 2 ? readU64(40) : BigInt(readU32(32));
  const phEntSize = BigInt(readU16(eiClass === 2 ? 54 : 42));
  const phNum = BigInt(readU16(eiClass === 2 ? 56 : 44));
  const shEntSize = BigInt(readU16(eiClass === 2 ? 58 : 46));
  const shNum = BigInt(readU16(eiClass === 2 ? 60 : 48));

  const phEnd = phOff + phEntSize * phNum;
  const shEnd = shOff + shEntSize * shNum;
  if (phEnd > fileSize || shEnd > fileSize) {
    throw new Error("Invalid AppImage: truncated ELF program or section header table");
  }

  const minPayloadStart = Number(phEnd > shEnd ? phEnd : shEnd);
  if (buf.length <= minPayloadStart + 4) {
    throw new Error("Invalid AppImage: missing SquashFS payload after ELF runtime");
  }
  const sqshLe = buf.indexOf(Buffer.from("hsqs", "ascii"), minPayloadStart);
  const sqshBe = buf.indexOf(Buffer.from("sqsh", "ascii"), minPayloadStart);
  if (sqshLe === -1 && sqshBe === -1) {
    throw new Error("Invalid AppImage: missing embedded SquashFS signature");
  }

  return {
    formatVerified: true,
    container: "elf-appimage-type2",
    runtimeArch,
    payloadArch: "unverified",
  };
}

/**
 * Validates a macOS UDIF DMG trailer (`koly`, version 4, headerSize 512, valid fork/XML bounds).
 */
export function inspectDmgImage(buf) {
  if (!Buffer.isBuffer(buf) || buf.length < 512) {
    throw new Error("Invalid DMG: file is too small to contain a UDIF koly trailer");
  }
  const trailerStart = buf.length - 512;
  const trailer = buf.subarray(trailerStart);
  if (trailer.toString("ascii", 0, 4) !== "koly") {
    throw new Error("Invalid DMG: missing UDIF koly trailer signature");
  }
  const version = trailer.readUInt32BE(4);
  const headerSize = trailer.readUInt32BE(8);
  if (version !== 4 || headerSize !== 512) {
    throw new Error(`Invalid DMG: unexpected UDIF version (${version}) or header size (${headerSize})`);
  }
  const dataForkOffset = trailer.readBigUInt64BE(24);
  const dataForkLength = trailer.readBigUInt64BE(32);
  const xmlOffset = trailer.readBigUInt64BE(216);
  const xmlLength = trailer.readBigUInt64BE(224);
  const limit = BigInt(trailerStart);
  if (dataForkLength === 0n || dataForkOffset + dataForkLength > limit) {
    throw new Error("Invalid DMG: invalid or truncated data fork bounds");
  }
  if (xmlLength === 0n || xmlOffset + xmlLength > limit) {
    throw new Error("Invalid DMG: invalid or truncated XML plist bounds");
  }

  return {
    formatVerified: true,
    container: "udif-dmg",
    udifVersion: version,
    payloadArch: "unverified",
  };
}

/**
 * Dispatches container content validation for a bundle format before hashing or copying.
 */
export function inspectArtifactContent(format, buf, { expectedPlatform = null } = {}) {
  switch (format) {
    case "nsis":
      return inspectNsisInstaller(buf);
    case "deb":
      return inspectDebPackage(buf);
    case "appimage":
      return inspectAppImage(buf, expectedPlatform);
    case "dmg":
      return inspectDmgImage(buf);
    default:
      throw new Error(`Unsupported artifact format: ${format}`);
  }
}

export function sha256Buffer(data) {
  return createHash("sha256").update(data).digest("hex");
}

export function sha256File(filePath) {
  return sha256Buffer(fs.readFileSync(filePath));
}

function listFilesRecursive(dir) {
  if (!fs.existsSync(dir)) return [];
  const results = [];
  const stack = [dir];
  while (stack.length > 0) {
    const current = stack.pop();
    const entries = fs.readdirSync(current, { withFileTypes: true });
    entries.sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      if (entry.name.startsWith(".")) continue;
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) {
        stack.push(full);
      } else if (entry.isFile()) {
        results.push(full);
      }
    }
  }
  return results;
}

function probeNativeDebArch(debPath) {
  if (process.platform !== "linux") return null;
  try {
    const arch = execFileSync("dpkg-deb", ["--field", debPath, "Architecture"], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
    return arch || null;
  } catch {
    return null;
  }
}

/**
 * Parses a macOS Mach-O (64-bit thin or universal fat) binary header read-only.
 */
export function inspectMachOBinary(buf) {
  if (!Buffer.isBuffer(buf) || buf.length < 32) {
    throw new Error("Invalid Mach-O binary: file is too small");
  }
  const magicBE = buf.readUInt32BE(0);
  const magicLE = buf.readUInt32LE(0);
  const cpuArch = (cputype) => {
    if (cputype === 0x01000007) return "x86_64";
    if (cputype === 0x0100000c) return "arm64";
    return `unknown-0x${cputype.toString(16)}`;
  };
  if (magicLE === 0xfeedfacf) {
    const cputype = buf.readUInt32LE(4);
    return { format: "Mach-O-64", archs: [cpuArch(cputype)] };
  }
  if (magicBE === 0xfeedfacf) {
    const cputype = buf.readUInt32BE(4);
    return { format: "Mach-O-64", archs: [cpuArch(cputype)] };
  }
  if (magicBE === 0xcafebabe) {
    const count = buf.readUInt32BE(4);
    if (count === 0 || count > 8 || 8 + count * 20 > buf.length) {
      throw new Error("Invalid Mach-O fat binary header");
    }
    const archs = [];
    for (let i = 0; i < count; i += 1) {
      archs.push(cpuArch(buf.readUInt32BE(8 + i * 20)));
    }
    return { format: "Mach-O-Fat", archs };
  }
  throw new Error("Invalid Mach-O binary: unrecognized header magic");
}

function expectedMacosArch(platform) {
  if (platform === "macos-arm64") return { binary: "arm64", runner: "ARM64" };
  if (platform === "macos-x64") return { binary: "x86_64", runner: "X64" };
  return null;
}

/**
 * Validates that `bundleDir` contains fresh, nonempty, uniquely matching artifacts
 * whose binary contents match their declared package format before hashing or copying.
 */
export function validateBundleDir({
  bundleDir,
  platform,
  version = EXPECTED_VERSION,
  minMtimeMs = null,
  appBinaryPath = null,
  requireAppBinary = false,
  target = null,
  runnerArch = null,
  requireRunnerArch = false,
}) {
  if (!bundleDir || !fs.existsSync(bundleDir) || !fs.statSync(bundleDir).isDirectory()) {
    throw new Error("Bundle directory does not exist");
  }
  if (minMtimeMs !== null && (!Number.isFinite(minMtimeMs) || minMtimeMs < 0)) {
    throw new Error("Invalid freshness threshold");
  }

  const expectedTgt = defaultTarget(platform);
  if (target !== null && expectedTgt !== "unknown" && target !== expectedTgt) {
    throw new Error(`Target mismatch for ${platform}: got ${target}, expected ${expectedTgt}`);
  }
  const macExpect = expectedMacosArch(platform);
  if (macExpect && requireRunnerArch && !runnerArch) {
    throw new Error(`Missing native runner architecture evidence (--runner-arch required for ${platform})`);
  }
  if (macExpect && runnerArch && runnerArch !== macExpect.runner) {
    throw new Error(`Runner architecture mismatch for ${platform}: got ${runnerArch}, expected ${macExpect.runner}`);
  }

  let verifiedAppBinary = null;
  if (requireAppBinary && !appBinaryPath) {
    throw new Error("--app-binary is required for this validation run");
  }
  if (appBinaryPath) {
    if (!fs.existsSync(appBinaryPath) || !fs.statSync(appBinaryPath).isFile()) {
      throw new Error("Specified --app-binary does not exist");
    }
    const appStat = fs.statSync(appBinaryPath);
    if (appStat.size <= 0) {
      throw new Error("Specified --app-binary is empty");
    }
    if (minMtimeMs !== null && appStat.mtimeMs < minMtimeMs) {
      throw new Error("Application binary is stale (older than build start)");
    }
    if (platform === "windows-x64") {
      verifiedAppBinary = inspectPeBinary(fs.readFileSync(appBinaryPath));
      if (verifiedAppBinary.arch !== "x64") {
        throw new Error(`Expected x64 application payload binary, got ${verifiedAppBinary.arch}`);
      }
    } else if (macExpect) {
      verifiedAppBinary = inspectMachOBinary(fs.readFileSync(appBinaryPath));
      if (!verifiedAppBinary.archs.includes(macExpect.binary)) {
        throw new Error(
          `Expected ${macExpect.binary} Mach-O binary for ${platform}, got [${verifiedAppBinary.archs.join(", ")}]`,
        );
      }
    }
  }

  const specs = getPlatformSpecs(platform, version);
  const artifacts = [];
  const seenNames = new Set();

  for (const spec of specs) {
    const subdirPath = path.join(bundleDir, spec.subdir);
    if (!fs.existsSync(subdirPath) || !fs.statSync(subdirPath).isDirectory()) {
      throw new Error(`Missing bundle directory for format: ${spec.format}`);
    }

    const candidates = listFilesRecursive(subdirPath)
      .filter((p) => path.basename(p).toLowerCase().endsWith(spec.ext.toLowerCase()))
      .filter(
        (p) =>
          !isKnownLinuxAppImageHelper({
            platform,
            format: spec.format,
            subdirPath,
            filePath: p,
          }),
      );

    if (candidates.length === 0) {
      throw new Error(`Missing artifact for format: ${spec.format}`);
    }

    const unexpected = candidates
      .filter((p) => !spec.match.test(path.basename(p)))
      .map((p) => path.relative(subdirPath, p).split(path.sep).join("/"));
    if (unexpected.length > 0) {
      throw new Error(
        `Unexpected artifact for ${spec.format} (${unexpected.join(", ")}); expected ${spec.match}`,
      );
    }

    if (candidates.length > 1) {
      throw new Error(`Duplicate artifacts found for format: ${spec.format}`);
    }

    const filePath = candidates[0];
    const fileName = path.basename(filePath);
    if (seenNames.has(fileName)) {
      throw new Error(`Duplicate artifact filename: ${fileName}`);
    }
    seenNames.add(fileName);

    const stat = fs.statSync(filePath);
    if (!stat.isFile()) {
      throw new Error(`Artifact is not a regular file: ${fileName}`);
    }
    if (stat.size <= 0) {
      throw new Error(`Artifact is empty: ${fileName}`);
    }
    if (minMtimeMs !== null && stat.mtimeMs < minMtimeMs) {
      throw new Error(`Artifact is stale (older than build start): ${fileName}`);
    }

    // Validate container content BEFORE computing digests or copying outputs.
    const data = fs.readFileSync(filePath);
    const contentEvidence = inspectArtifactContent(spec.format, data, {
      expectedPlatform: platform,
    });
    if (spec.format === "nsis" && verifiedAppBinary) {
      contentEvidence.separateAppBinaryArch = verifiedAppBinary.arch;
      contentEvidence.separateAppBinaryFormat = verifiedAppBinary.peFormat;
      contentEvidence.payloadArch = "unverified-inside-installer-container";
    }
    if (spec.format === "dmg" && verifiedAppBinary) {
      contentEvidence.separateAppBinaryArch = verifiedAppBinary.archs.join(",");
      contentEvidence.separateAppBinaryFormat = verifiedAppBinary.format;
      contentEvidence.payloadArch = "unverified-inside-dmg-container";
    }
    if (spec.format === "deb") {
      const debArch = probeNativeDebArch(filePath);
      if (debArch) {
        contentEvidence.debControlArch = debArch;
        if (platform === "linux-x64" && debArch !== "amd64") {
          throw new Error(`Invalid Debian package architecture (${debArch}); expected amd64`);
        }
        contentEvidence.payloadArch = "verified-via-dpkg-deb-metadata";
      }
    }

    artifacts.push({
      format: spec.format,
      fileName,
      relPath: `${spec.subdir}/${fileName}`,
      sizeBytes: stat.size,
      sha256: sha256Buffer(data),
      contentEvidence,
    });
  }

  return {
    ok: true,
    platform,
    version,
    artifacts,
  };
}

/**
 * Formats portable GNU `sha256sum`-compatible lines using basenames only.
 */
export function formatSha256Sums(artifacts) {
  if (!Array.isArray(artifacts) || artifacts.length === 0) {
    throw new Error("Cannot format SHA256SUMS for an empty artifact list");
  }
  const seen = new Set();
  const sorted = [...artifacts].sort((a, b) => a.fileName.localeCompare(b.fileName));
  const lines = [];
  for (const item of sorted) {
    if (!/^[0-9a-f]{64}$/.test(item.sha256)) {
      throw new Error(`Invalid SHA-256 digest for ${item.fileName}`);
    }
    if (!item.fileName || /[/\\]/.test(item.fileName) || item.fileName === ".." || item.fileName === ".") {
      throw new Error("Artifact filename must be a plain basename");
    }
    if (seen.has(item.fileName)) {
      throw new Error(`Duplicate SHA256SUMS entry: ${item.fileName}`);
    }
    seen.add(item.fileName);
    lines.push(`${item.sha256}  ${item.fileName}`);
  }
  return `${lines.join("\n")}\n`;
}

/**
 * Independently verifies a portable `SHA256SUMS` file against regular files in `dir`.
 * Rejects malformed lines, path traversal, duplicates, missing files, and digest mismatches.
 */
export function verifySha256Sums({ sumsText, dir }) {
  if (typeof sumsText !== "string") {
    throw new Error("SHA256SUMS content must be text");
  }
  const lines = sumsText.split(/\r?\n/).filter((line) => line.length > 0);
  if (lines.length === 0) {
    throw new Error("SHA256SUMS file is empty");
  }

  const seen = new Set();
  const verified = [];
  for (const line of lines) {
    const match = /^([0-9a-f]{64})  ([^/\\]+)$/.exec(line);
    if (!match) {
      throw new Error("Malformed line in SHA256SUMS");
    }
    const [, expectedDigest, fileName] = match;
    if (fileName === "." || fileName === "..") {
      throw new Error("Invalid filename in SHA256SUMS");
    }
    if (seen.has(fileName)) {
      throw new Error(`Duplicate entry in SHA256SUMS: ${fileName}`);
    }
    seen.add(fileName);

    const filePath = path.join(dir, fileName);
    if (!fs.existsSync(filePath) || !fs.statSync(filePath).isFile()) {
      throw new Error(`Missing file listed in SHA256SUMS: ${fileName}`);
    }
    const stat = fs.statSync(filePath);
    if (stat.size <= 0) {
      throw new Error(`Empty file listed in SHA256SUMS: ${fileName}`);
    }
    const actualDigest = sha256File(filePath);
    if (actualDigest !== expectedDigest) {
      throw new Error(`SHA-256 mismatch for ${fileName}`);
    }
    verified.push({ fileName, sizeBytes: stat.size, sha256: actualDigest });
  }

  return { ok: true, count: verified.length, verified };
}

/**
 * Builds privacy-safe provenance JSON with zero absolute paths, usernames, or hostnames.
 * Only proven clean hosted CI builds may report `clean-ci-test-only`.
 */
export function buildProvenance({
  platform,
  version = EXPECTED_VERSION,
  identifier = EXPECTED_IDENTIFIER,
  target,
  runnerArch = null,
  gitRev,
  dirty,
  ciVerified = false,
  toolVersions,
  artifacts,
}) {
  const isDirty = Boolean(dirty);
  const validSha = isValidGitSha(gitRev);
  if (ciVerified && (isDirty || !validSha)) {
    throw new Error("Cannot record clean-ci-test-only provenance for dirty or invalid Git state");
  }
  const expectedTgt = defaultTarget(platform);
  if (expectedTgt !== "unknown" && target !== expectedTgt) {
    throw new Error(`Target mismatch for ${platform}: got ${target}, expected ${expectedTgt}`);
  }
  const buildKind = isDirty || !validSha
    ? "dirty-local-test-only"
    : ciVerified
      ? "clean-ci-test-only"
      : "clean-local-test-only";

  return {
    product: EXPECTED_PRODUCT,
    version,
    identifier,
    platform,
    target,
    ...(runnerArch ? { runnerArch } : {}),
    gitRevision: gitRev,
    dirty: isDirty,
    buildKind,
    signingStatus: "unsigned-unnotarized-test-only",
    toolVersions,
    artifacts: artifacts.map(({ format, fileName, sizeBytes, sha256, contentEvidence }) => ({
      format,
      fileName,
      sizeBytes,
      sha256,
      contentEvidence: contentEvidence || { formatVerified: false, payloadArch: "unverified" },
    })),
  };
}

function readToolVersion(cmd, args) {
  try {
    return execFileSync(cmd, args, { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] })
      .trim()
      .split(/\r?\n/)[0];
  } catch {
    return "unavailable";
  }
}

function parsePorcelainZ(statusText) {
  const tokens = statusText.split("\0");
  const entries = [];
  for (let i = 0; i < tokens.length; i += 1) {
    const token = tokens[i];
    if (!token || token.length < 4) continue;
    const statusCode = token.slice(0, 2);
    const filePath = token.slice(3);
    entries.push({ statusCode, filePath });
    if (statusCode.includes("R") || statusCode.includes("C")) {
      i += 1;
    }
  }
  return entries;
}

function canonicalizePath(p) {
  const resolved = path.resolve(p);
  try {
    const real = fs.realpathSync.native(resolved);
    return process.platform === "win32" ? real.toLowerCase() : real;
  } catch {
    return process.platform === "win32" ? resolved.toLowerCase() : resolved;
  }
}

function isPathInsideDir(parentDir, candidatePath) {
  const rel = path.relative(canonicalizePath(parentDir), canonicalizePath(candidatePath));
  return rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel));
}

/**
 * Reads Git repository root, HEAD commit SHA, and full porcelain cleanliness
 * (including all untracked files) without mutating the repository.
 */
export function readGitMetadata({ cwd = process.cwd() } = {}) {
  let repoRoot = null;
  let gitRev = "unknown";
  let gitRevValid = false;
  let dirty = true;
  let dirtyPaths = [];
  let gitError = null;

  try {
    repoRoot = execFileSync("git", ["rev-parse", "--show-toplevel"], {
      cwd,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    }).trim();
  } catch {
    repoRoot = null;
  }

  try {
    const rawRev = execFileSync("git", ["rev-parse", "HEAD"], {
      cwd,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    }).trim();
    if (isValidGitSha(rawRev)) {
      gitRev = rawRev;
      gitRevValid = true;
    } else {
      gitError = "HEAD is not a valid 40-character lowercase hex commit SHA";
    }
  } catch {
    gitRev = "unknown";
    gitError = "Unable to read Git HEAD revision";
  }

  try {
    const status = execFileSync("git", ["status", "--porcelain=v1", "--untracked-files=all", "-z"], {
      cwd,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    const entries = parsePorcelainZ(status);
    dirtyPaths = entries.map((e) => e.filePath);
    dirty = entries.length > 0;
  } catch {
    dirty = true;
    if (!gitError) {
      gitError = "Unable to read Git working-tree status";
    }
  }

  return { repoRoot, gitRev, gitRevValid, dirty, dirtyPaths, gitError };
}

/**
 * Validates source integrity and environment variable consistency, returning the
 * truthful buildKind. Checking `GITHUB_ACTIONS` and `GITHUB_SHA` enforces
 * consistency between environment metadata and Git HEAD; it is not cryptographic
 * proof of CI origin.
 *
 * `--require-clean-ci` is a requirement that must be satisfied, never evidence
 * that execution is occurring inside GitHub Actions.
 */
export function evaluateSourceProvenance({
  gitMeta,
  env = process.env,
  requireCleanCi = false,
  expectedGitSha = null,
}) {
  const isGitHubActions = env.GITHUB_ACTIONS === "true";
  const envSha =
    typeof env.GITHUB_SHA === "string" && env.GITHUB_SHA.length > 0
      ? env.GITHUB_SHA
      : null;

  if (expectedGitSha !== null && !isValidGitSha(expectedGitSha)) {
    throw new Error("Expected Git SHA must be a valid 40-character lowercase hex commit SHA");
  }

  if (requireCleanCi && !isGitHubActions) {
    throw new Error(
      "Hosted CI provenance check failed: --require-clean-ci requires GITHUB_ACTIONS=true",
    );
  }

  if (isGitHubActions) {
    if (gitMeta.gitError || !gitMeta.gitRevValid || !isValidGitSha(gitMeta.gitRev)) {
      throw new Error(
        `Hosted CI provenance check failed: ${gitMeta.gitError || "invalid or unknown Git revision"}`,
      );
    }
    if (!isValidGitSha(envSha)) {
      throw new Error(
        "Hosted CI provenance check failed: missing or invalid GITHUB_SHA",
      );
    }
    if (gitMeta.gitRev !== envSha) {
      throw new Error(
        `Hosted CI provenance check failed: HEAD (${gitMeta.gitRev}) does not match GITHUB_SHA (${envSha})`,
      );
    }
    if (expectedGitSha !== null && gitMeta.gitRev !== expectedGitSha) {
      throw new Error(
        `Hosted CI provenance check failed: HEAD (${gitMeta.gitRev}) does not match --expected-git-sha (${expectedGitSha})`,
      );
    }
    if (gitMeta.dirty) {
      const sample = gitMeta.dirtyPaths.slice(0, 5).join(", ");
      const detail = sample ? ` (${sample}${gitMeta.dirtyPaths.length > 5 ? ", ..." : ""})` : "";
      throw new Error(`Hosted CI provenance check failed: source working tree is dirty${detail}`);
    }
    return { hostedCi: true, ciVerified: true, buildKind: "clean-ci-test-only" };
  }

  if (expectedGitSha !== null && (!gitMeta.gitRevValid || gitMeta.gitRev !== expectedGitSha)) {
    throw new Error(
      `Source provenance check failed: HEAD (${gitMeta.gitRev}) does not match --expected-git-sha (${expectedGitSha})`,
    );
  }

  if (!gitMeta.dirty && gitMeta.gitRevValid && isValidGitSha(gitMeta.gitRev)) {
    return { hostedCi: false, ciVerified: false, buildKind: "clean-local-test-only" };
  }
  return { hostedCi: false, ciVerified: false, buildKind: "dirty-local-test-only" };
}

function parseArgs(argv) {
  const opts = {};
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--copy-artifacts") {
      opts.copyArtifacts = true;
      continue;
    }
    if (arg === "--require-app-binary") {
      opts.requireAppBinary = true;
      continue;
    }
    if (arg === "--require-clean-ci") {
      opts.requireCleanCi = true;
      continue;
    }
    if (!arg.startsWith("--") || i + 1 >= argv.length) {
      throw new Error(`Invalid argument: ${arg}`);
    }
    opts[arg.slice(2)] = argv[i + 1];
    i += 1;
  }
  return opts;
}

function defaultTarget(platform) {
  switch (platform) {
    case "windows-x64":
      return "x86_64-pc-windows-msvc";
    case "linux-x64":
      return "x86_64-unknown-linux-gnu";
    case "macos-arm64":
      return "aarch64-apple-darwin";
    case "macos-x64":
      return "x86_64-apple-darwin";
    default:
      return "unknown";
  }
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts["verify-sums"]) {
    if (!opts.dir) {
      throw new Error("--dir is required with --verify-sums");
    }
    const sumsText = fs.readFileSync(opts["verify-sums"], "utf8");
    const result = verifySha256Sums({ sumsText, dir: opts.dir });
    console.log(`PASS: verified ${result.count} artifact digest(s)`);
    return;
  }

  if (!opts.platform || !opts["bundle-dir"] || !opts["out-dir"]) {
    throw new Error("Required: --platform <name> --bundle-dir <dir> --out-dir <dir>");
  }

  // Capture source revision and cleanliness BEFORE creating or writing any output files.
  const requireCleanCi = Boolean(opts.requireCleanCi);
  const expectedGitSha = opts["expected-git-sha"] ?? null;
  const initialGitMeta = readGitMetadata();
  const initialEval = evaluateSourceProvenance({
    gitMeta: initialGitMeta,
    env: process.env,
    requireCleanCi,
    expectedGitSha,
  });

  const version = opts.version || EXPECTED_VERSION;
  const minMtimeMs = opts["min-mtime-ms"] ? Number(opts["min-mtime-ms"]) : null;
  const target = opts.target || defaultTarget(opts.platform);
  const runnerArch = opts["runner-arch"] || null;
  const validation = validateBundleDir({
    bundleDir: opts["bundle-dir"],
    platform: opts.platform,
    version,
    minMtimeMs,
    appBinaryPath: opts["app-binary"] || null,
    requireAppBinary: Boolean(opts.requireAppBinary),
    target,
    runnerArch,
    requireRunnerArch: requireCleanCi && Boolean(expectedMacosArch(opts.platform)),
  });

  const outDir = opts["out-dir"];
  fs.mkdirSync(outDir, { recursive: true });

  if (opts.copyArtifacts) {
    for (const item of validation.artifacts) {
      const src = path.join(opts["bundle-dir"], item.relPath);
      const dst = path.join(outDir, item.fileName);
      fs.copyFileSync(src, dst);
    }
  }

  const sumsText = formatSha256Sums(validation.artifacts);
  fs.writeFileSync(path.join(outDir, "SHA256SUMS"), sumsText, "utf8");

  // Re-verify source integrity after writing outputs; hosted CI fails before writing provenance.json.
  const postGitMeta = readGitMetadata();
  if (initialGitMeta.gitRevValid && postGitMeta.gitRev !== initialGitMeta.gitRev) {
    throw new Error(
      `Source HEAD changed during packaging validation (${initialGitMeta.gitRev} -> ${postGitMeta.gitRev})`,
    );
  }
  if (initialEval.hostedCi) {
    evaluateSourceProvenance({
      gitMeta: postGitMeta,
      env: process.env,
      requireCleanCi,
      expectedGitSha,
    });
  } else if (postGitMeta.repoRoot && postGitMeta.dirtyPaths.length > 0) {
    const canonicalRoot = canonicalizePath(postGitMeta.repoRoot);
    const unexpectedPostDirty = postGitMeta.dirtyPaths.filter(
      (relPath) => !isPathInsideDir(outDir, path.join(canonicalRoot, relPath)),
    );
    if (unexpectedPostDirty.length > 0 && !initialGitMeta.dirty) {
      throw new Error(
        `Source working tree changed during packaging validation (${unexpectedPostDirty.slice(0, 5).join(", ")})`,
      );
    }
  }

  const provenance = buildProvenance({
    platform: opts.platform,
    version,
    identifier: EXPECTED_IDENTIFIER,
    target,
    runnerArch,
    gitRev: initialGitMeta.gitRev,
    dirty: initialGitMeta.dirty,
    ciVerified: initialEval.ciVerified,
    toolVersions: {
      node: process.version,
      rustc: readToolVersion("rustc", ["--version"]),
      cargo: readToolVersion("cargo", ["--version"]),
    },
    artifacts: validation.artifacts,
  });
  fs.writeFileSync(
    path.join(outDir, "provenance.json"),
    `${JSON.stringify(provenance, null, 2)}\n`,
    "utf8",
  );

  console.log(
    `PASS: validated ${validation.artifacts.length} ${opts.platform} artifact(s) for v${version} (${provenance.buildKind})`,
  );
}

const isEntrypoint = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isEntrypoint) {
  try {
    main();
  } catch (err) {
    console.error(`FAIL: ${err instanceof Error ? err.message : String(err)}`);
    process.exit(1);
  }
}
