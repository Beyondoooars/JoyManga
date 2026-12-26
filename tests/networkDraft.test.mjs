import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  formatNetworkSummary,
  parseProxyHostDraft,
  sanitizeDomainInput,
  validateDomainDraft,
  validateProxyHostDraft,
} from '../src/utils/networkDraft.ts'

test('sanitizeDomainInput strips protocols, paths, queries, fragments, and trailing dots', () => {
  assert.equal(sanitizeDomainInput('  https://www.cdnbtd.cc/album/123?foo=bar#top  '), 'www.cdnbtd.cc')
  assert.equal(sanitizeDomainInput('http://cdn-msp2.jmapiproxy2.cc./'), 'cdn-msp2.jmapiproxy2.cc')
  assert.equal(sanitizeDomainInput('   '), '')
})

test('validateDomainDraft rejects empty or malformed domains', () => {
  assert.equal(validateDomainDraft(''), '域名不能为空')
  assert.match(validateDomainDraft('localhost') ?? '', /有效域名/)
  assert.match(validateDomainDraft('user@example.com') ?? '', /有效域名/)
  assert.equal(validateDomainDraft('api.example.com'), null)
})

test('parseProxyHostDraft extracts host and valid port from pasted proxy URLs and IPv6 literals', () => {
  assert.deepEqual(parseProxyHostDraft('socks5://127.0.0.1:10808/', 7890), { host: '127.0.0.1', port: 10808 })
  assert.deepEqual(parseProxyHostDraft('http://192.168.1.5:7891/pac', 7890), { host: '192.168.1.5', port: 7891 })
  assert.deepEqual(parseProxyHostDraft('[::1]:1080', 7890), { host: '::1', port: 1080 })
  assert.deepEqual(parseProxyHostDraft('::1', 7890), { host: '::1', port: 7890 })
  assert.deepEqual(parseProxyHostDraft('127.0.0.1:99999', 7890), { host: '127.0.0.1:99999', port: 7890 })
  assert.equal(validateProxyHostDraft('127.0.0.1'), null)
  assert.equal(validateProxyHostDraft('::1'), null)
  assert.equal(validateProxyHostDraft('[::1]'), null)
  assert.equal(validateProxyHostDraft(''), '代理主机不能为空')
  assert.match(validateProxyHostDraft('127.0.0.1:99999') ?? '', /端口号/)
  assert.match(validateProxyHostDraft('user:pass@127.0.0.1') ?? '', /账号密码/)
  assert.match(validateProxyHostDraft('[::1') ?? '', /方括号/)
  assert.match(validateProxyHostDraft('[not-ipv6]') ?? '', /IPv6/)
})

test('formatNetworkSummary produces concise route and proxy/VPN summaries without truncation', () => {
  const presets = [{ mode: 'Domain2', label: '线路1', domain: 'www.cdnbtd.cc' }]
  const base = {
    apiDomainMode: 'Auto',
    customApiDomain: 'my-api.example.com',
    proxyMode: 'NoProxy',
    proxyHost: '127.0.0.1',
    proxyPort: 7890,
    bypassProxyWhenVpn: true,
  }

  assert.equal(formatNetworkSummary(base, false, presets), '自动优选 · 直连')
  assert.equal(formatNetworkSummary(base, true, presets), '自动优选 · VPN 已连接')
  assert.equal(
    formatNetworkSummary({ ...base, apiDomainMode: 'Domain2', proxyMode: 'Socks5', proxyPort: 10808 }, false, presets),
    '接口线路1 · SOCKS5 127.0.0.1:10808',
  )
  assert.equal(
    formatNetworkSummary({ ...base, proxyMode: 'Socks5', proxyHost: '::1', proxyPort: 10808 }, false, presets),
    '自动优选 · SOCKS5 [::1]:10808',
  )
  assert.equal(
    formatNetworkSummary(
      { ...base, proxyMode: 'Socks5', proxyHost: '[2001:db8::1]', proxyPort: 10808 },
      false,
      presets,
    ),
    '自动优选 · SOCKS5 [2001:db8::1]:10808',
  )
  // 开启 VPN 且默认跳过手动代理时，应明确展示 VPN 已连接
  assert.equal(
    formatNetworkSummary({ ...base, proxyMode: 'Socks5', proxyPort: 10808, bypassProxyWhenVpn: true }, true, presets),
    '自动优选 · VPN 已连接',
  )
  // 用户关闭 VPN 跳过开关（例如 AdGuard 本地 VPN）时，应展示实际生效的 SOCKS5 代理
  assert.equal(
    formatNetworkSummary({ ...base, proxyMode: 'Socks5', proxyPort: 10808, bypassProxyWhenVpn: false }, true, presets),
    '自动优选 · SOCKS5 127.0.0.1:10808',
  )
})
