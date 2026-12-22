export type PlatformKey = 'windows' | 'linux' | 'macos'

export interface PlatformReleaseEntry {
  readonly key: PlatformKey
  readonly name: string
  readonly statusLabel: string
  readonly detail: string
  readonly expectedFormat: string
  readonly downloadUrl: string | null
  readonly sha256: string | null
}

export interface ReleaseConfig {
  /**
   * Public downloads remain strictly disabled until verified, signed releases are
   * published by the repository owner. Local test installers and CI artifacts must
   * never be placed here.
   */
  readonly downloadsEnabled: boolean
  readonly publicVersion: string | null
  readonly repositoryUrl: string
  readonly contributingUrl: string
  readonly licenseUrl: string
  readonly issuesUrl: string
  readonly platforms: readonly PlatformReleaseEntry[]
}

const CANONICAL_REPOSITORY_URL = 'https://github.com/rohitkhade8500/whatgrew'
const CANONICAL_REPOSITORY_PATH = '/rohitkhade8500/whatgrew'
const SEMVER_PATTERN = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/
const SHA256_PATTERN = /^[0-9a-f]{64}$/

export const RELEASE_CONFIG: ReleaseConfig = {
  downloadsEnabled: false,
  publicVersion: null,
  repositoryUrl: CANONICAL_REPOSITORY_URL,
  contributingUrl: `${CANONICAL_REPOSITORY_URL}/blob/main/CONTRIBUTING.md`,
  licenseUrl: `${CANONICAL_REPOSITORY_URL}/blob/main/LICENSE`,
  issuesUrl: `${CANONICAL_REPOSITORY_URL}/issues`,
  platforms: [
    {
      key: 'windows',
      name: 'Windows',
      statusLabel: 'Early test build only',
      detail: 'WhatGrew already runs on Windows x64 during development. Public installers are paused until code signing and final release checks finish.',
      expectedFormat: 'Windows installer (x64)',
      downloadUrl: null,
      sha256: null,
    },
    {
      key: 'linux',
      name: 'Linux',
      statusLabel: 'Linux testing still needed',
      detail: 'Linux recording code and package setup are ready for x64. Automated checks on a real Linux runner have not run yet.',
      expectedFormat: 'DEB and AppImage (x64)',
      downloadUrl: null,
      sha256: null,
    },
    {
      key: 'macos',
      name: 'macOS',
      statusLabel: 'macOS testing still needed',
      detail: 'macOS recording code and disk image setup are ready. Automated checks on a real Mac and Apple signing are still pending.',
      expectedFormat: 'DMG (Apple silicon or Intel)',
      downloadUrl: null,
      sha256: null,
    },
  ],
}

function getAllowedArtifactNames(platformKey: PlatformKey, version: string): readonly string[] {
  switch (platformKey) {
    case 'windows':
      return [`WhatGrew_${version}_x64-setup.exe`]
    case 'linux':
      return [
        `WhatGrew_${version}_amd64.deb`,
        `WhatGrew_${version}_amd64.AppImage`,
      ]
    case 'macos':
      return [
        `WhatGrew_${version}_aarch64.dmg`,
        `WhatGrew_${version}_x64.dmg`,
      ]
  }
}

/**
 * Returns a verified public download URL only when downloads are explicitly enabled
 * and the entry points strictly to a matching HTTPS GitHub Release asset for the
 * configured repository, version tag, platform, architecture, format, and checksum.
 * Note: a configured SHA-256 string validates config format only and does not verify
 * remote release integrity by itself.
 */
export function resolvePublicDownloadUrl(
  config: ReleaseConfig,
  platform: PlatformReleaseEntry,
): string | null {
  if (!config.downloadsEnabled || !config.publicVersion) {
    return null
  }
  if (config.repositoryUrl !== CANONICAL_REPOSITORY_URL) {
    return null
  }
  const version = config.publicVersion
  if (!SEMVER_PATTERN.test(version)) {
    return null
  }
  if (!platform.sha256 || !SHA256_PATTERN.test(platform.sha256)) {
    return null
  }
  const rawUrl = platform.downloadUrl
  if (!rawUrl || typeof rawUrl !== 'string') {
    return null
  }

  // Reject whitespace, control chars, traversal, encoded separators, backslashes,
  // userinfo, queries, and fragments before URL normalization can mask them.
  if (
    rawUrl !== rawUrl.trim() ||
    /[\u0000-\u0020\u007f\\?#@%]/.test(rawUrl) ||
    rawUrl.includes('..')
  ) {
    return null
  }

  const expectedPrefix = `${CANONICAL_REPOSITORY_URL}/releases/download/v${version}/`
  if (!rawUrl.startsWith(expectedPrefix)) {
    return null
  }

  const fileName = rawUrl.slice(expectedPrefix.length)
  if (!fileName || fileName.includes('/')) {
    return null
  }

  const allowedFiles = getAllowedArtifactNames(platform.key, version)
  if (!allowedFiles.includes(fileName)) {
    return null
  }

  let parsed: URL
  try {
    parsed = new URL(rawUrl)
  } catch {
    return null
  }

  const expectedPathname = `${CANONICAL_REPOSITORY_PATH}/releases/download/v${version}/${fileName}`
  if (
    parsed.protocol !== 'https:' ||
    parsed.origin !== 'https://github.com' ||
    parsed.username !== '' ||
    parsed.password !== '' ||
    parsed.port !== '' ||
    parsed.search !== '' ||
    parsed.hash !== '' ||
    parsed.pathname !== expectedPathname ||
    parsed.href !== rawUrl
  ) {
    return null
  }

  return rawUrl
}
