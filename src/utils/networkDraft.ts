import type { ApiDomainPreset, Config } from '../bindings.ts'

/**
 * 清洗用户粘贴或输入的自定义域名：
 * 自动剥离 `https://` / `http://` 等协议头、路径、查询串、锚点、首尾空格与末尾句点。
 */
export function sanitizeDomainInput(raw: string): string {
  const trimmed = raw.trim()
  if (!trimmed) return ''
  const withoutScheme = trimmed.replace(/^[a-z][a-z0-9+.-]*:\/\//i, '')
  const hostPart = withoutScheme.split(/[/?#]/)[0] ?? ''
  return hostPart.trim().replace(/\.+$/, '')
}

/**
 * 校验清洗后的自定义域名；返回 `null` 表示合法，否则返回简短错误提示。
 */
export function validateDomainDraft(sanitized: string): string | null {
  if (!sanitized) return '域名不能为空'
  if (sanitized.includes('@') || /\s/.test(sanitized) || !sanitized.includes('.')) {
    return '请填写有效域名（不含协议与路径）'
  }
  return null
}

/**
 * 解析并清洗代理主机草稿：
 * 支持粘贴 `http://127.0.0.1:7890`、`socks5://192.168.1.2:10808`、`[::1]:10808`，
 * 自动剥离协议与路径，并在携带合法端口时同步拆分出主机与端口。
 */
export function parseProxyHostDraft(raw: string, fallbackPort: number): { host: string; port: number } {
  const safeFallback =
    Number.isFinite(fallbackPort) && fallbackPort >= 1 && fallbackPort <= 65535 ? Math.round(fallbackPort) : 7890
  const trimmed = raw.trim()
  if (!trimmed) return { host: '', port: safeFallback }
  const withoutScheme = trimmed.replace(/^[a-z][a-z0-9+.-]*:\/\//i, '')
  const authority = (withoutScheme.split(/[/?#]/)[0] ?? '').trim()

  const bracketIpv6 = authority.match(/^\[([^\]]+)\](?::(\d{1,5}))?$/)
  if (bracketIpv6) {
    const parsedPort = bracketIpv6[2] ? Number(bracketIpv6[2]) : NaN
    const port = parsedPort >= 1 && parsedPort <= 65535 ? parsedPort : safeFallback
    return { host: bracketIpv6[1].trim(), port }
  }

  // 单冒号 host:port（排除多冒号的裸 IPv6 地址如 ::1）
  const firstColon = authority.indexOf(':')
  if (firstColon > 0 && firstColon === authority.lastIndexOf(':')) {
    const hostCandidate = authority.slice(0, firstColon).trim()
    const portStr = authority.slice(firstColon + 1).trim()
    if (/^\d{1,5}$/.test(portStr)) {
      const parsedPort = Number(portStr)
      if (parsedPort >= 1 && parsedPort <= 65535) {
        return { host: hostCandidate, port: parsedPort }
      }
    }
  }

  return { host: authority, port: safeFallback }
}

function isValidIpv6Literal(value: string): boolean {
  if (!value.includes(':')) return false
  if (!/^[0-9a-fA-F:.]+$/.test(value)) return false
  const doubleColonParts = value.split('::')
  if (doubleColonParts.length > 2) return false
  const groups = value.split(':').filter((part) => part.length > 0)
  if (doubleColonParts.length === 1 && groups.length !== 8 && !(value.includes('.') && groups.length === 7)) {
    return false
  }
  if (doubleColonParts.length === 2 && groups.length >= 8) return false
  return groups.every((group) => /^[0-9a-fA-F]{1,4}$/.test(group) || /^\d{1,3}(?:\.\d{1,3}){3}$/.test(group))
}

export function validateProxyHostDraft(host: string): string | null {
  if (!host) return '代理主机不能为空'
  if (host.includes('@')) {
    return '暂不支持携带账号密码的代理地址'
  }
  if (host.includes('/') || host.includes('://') || /\s/.test(host)) {
    return '请只填写主机名或 IP'
  }
  if (host.startsWith('[') || host.endsWith(']')) {
    if (!host.startsWith('[') || !host.endsWith(']')) {
      return '代理主机方括号不匹配，请填写合法的 IPv6 地址或主机名'
    }
    const inner = host.slice(1, -1)
    if (!isValidIpv6Literal(inner)) {
      return '方括号内必须是合法的 IPv6 地址'
    }
    return null
  }
  if (host.includes('[') || host.includes(']')) {
    return '代理主机方括号不匹配，请填写合法的 IPv6 地址或主机名'
  }
  if (host.includes(':')) {
    const firstColon = host.indexOf(':')
    if (firstColon > 0 && firstColon === host.lastIndexOf(':')) {
      return '代理端口号必须在 1~65535 之间'
    }
    if (!isValidIpv6Literal(host)) {
      return '请填写合法的 IPv6 地址或主机名'
    }
  }
  return null
}

/**
 * 设置首页一级菜单「网络与线路」的紧凑实时状态摘要，避免塞入超长诊断长句导致窄屏截断。
 */
export function formatNetworkSummary(
  config: Config | undefined,
  vpnActive: boolean,
  apiPresets: readonly ApiDomainPreset[] = [],
): string {
  if (!config) return '自动优选 · 直连'
  let routeLabel = '自动优选'
  if (config.apiDomainMode === 'Custom') {
    routeLabel = config.customApiDomain?.trim() || '自定义线路'
  } else if (config.apiDomainMode !== 'Auto') {
    const matched = apiPresets.find((preset) => preset.mode === config.apiDomainMode)
    routeLabel = matched ? `接口${matched.label}` : '指定线路'
  }

  const isManualProxy = config.proxyMode === 'Custom' || config.proxyMode === 'Socks5'
  const bypassForVpn = config.bypassProxyWhenVpn ?? true
  let connLabel = '直连'
  if (vpnActive && (!isManualProxy || bypassForVpn)) {
    connLabel = 'VPN 已连接'
  } else if (isManualProxy) {
    const proto = config.proxyMode === 'Socks5' ? 'SOCKS5' : 'HTTP'
    const host = config.proxyHost?.trim() || '127.0.0.1'
    const formattedHost = host.includes(':') && !host.startsWith('[') ? `[${host}]` : host
    connLabel = `${proto} ${formattedHost}:${config.proxyPort}`
  }

  return `${routeLabel} · ${connLabel}`
}
