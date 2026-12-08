interface Tally {
  total: number
  common: number
}

const walkGbk = (b: Uint8Array): Tally | null => {
  let total = 0
  let common = 0
  for (let i = 0; i < b.length; ) {
    const x = b[i]
    if (x < 0x80) {
      i += 1
      continue
    }
    if (x === 0x80 || x === 0xff) return null
    const y = b[i + 1]
    if (y === undefined) return null
    if (y >= 0x30 && y <= 0x39) {
      total += 1
      i += 4
      continue
    }
    if (y < 0x40 || y === 0x7f || y === 0xff) return null
    total += 1
    if (y >= 0xa1 && ((x >= 0xb0 && x <= 0xd7) || (x >= 0xa1 && x <= 0xa3))) {
      common += 1
    }
    i += 2
  }
  return { total, common }
}

const walkBig5 = (b: Uint8Array): Tally | null => {
  let total = 0
  let common = 0
  for (let i = 0; i < b.length; ) {
    const x = b[i]
    if (x < 0x80) {
      i += 1
      continue
    }
    if (x < 0x81 || x > 0xfe) return null
    const y = b[i + 1]
    if (
      y === undefined ||
      !((y >= 0x40 && y <= 0x7e) || (y >= 0xa1 && y <= 0xfe))
    ) {
      return null
    }
    total += 1
    if ((x >= 0xa4 && x <= 0xc6) || (x >= 0xa1 && x <= 0xa3)) common += 1
    i += 2
  }
  return { total, common }
}

const walkShiftJis = (b: Uint8Array): Tally | null => {
  let total = 0
  let common = 0
  for (let i = 0; i < b.length; ) {
    const x = b[i]
    if (x < 0x80) {
      i += 1
      continue
    }
    if (x >= 0xa1 && x <= 0xdf) {
      total += 1
      i += 1
      continue
    }
    if ((x >= 0x81 && x <= 0x9f) || (x >= 0xe0 && x <= 0xfc)) {
      const y = b[i + 1]
      if (y === undefined || y < 0x40 || y === 0x7f || y > 0xfc) return null
      total += 1
      if ((x >= 0x81 && x <= 0x84) || (x >= 0x88 && x <= 0x98)) common += 1
      i += 2
      continue
    }
    return null
  }
  return { total, common }
}

const LEGACY = [
  { encoding: 'gb18030', walk: walkGbk },
  { encoding: 'big5', walk: walkBig5 },
  { encoding: 'shift_jis', walk: walkShiftJis },
] as const

const sniffUtf16 = (bytes: Uint8Array): 'utf-16le' | 'utf-16be' | null => {
  const sample = Math.min(bytes.length - (bytes.length % 2), 4096)
  if (sample < 4) return null
  let evenZeros = 0
  let oddZeros = 0
  for (let i = 0; i < sample; i += 2) {
    if (bytes[i] === 0) evenZeros += 1
    if (bytes[i + 1] === 0) oddZeros += 1
  }
  const pairs = sample / 2
  if (oddZeros > pairs * 0.3 && evenZeros < pairs * 0.05) return 'utf-16le'
  if (evenZeros > pairs * 0.3 && oddZeros < pairs * 0.05) return 'utf-16be'
  return null
}

const asUtf8 = (bytes: Uint8Array): string | null => {
  const text = new TextDecoder('utf-8').decode(bytes)
  let broken = 0
  let nonAscii = 0
  for (const ch of text) {
    const code = ch.codePointAt(0) ?? 0
    if (code === 0xfffd) broken += 1
    else if (code > 0x7f) nonAscii += 1
  }
  return broken <= Math.max(2, nonAscii * 0.01) ? text : null
}

export const decodeTextBytes = (input: ArrayBuffer | Uint8Array): string => {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input)
  if (bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) {
    return new TextDecoder('utf-8').decode(bytes.subarray(3))
  }
  if (bytes[0] === 0xff && bytes[1] === 0xfe) {
    return new TextDecoder('utf-16le').decode(bytes.subarray(2))
  }
  if (bytes[0] === 0xfe && bytes[1] === 0xff) {
    return new TextDecoder('utf-16be').decode(bytes.subarray(2))
  }
  const utf16 = sniffUtf16(bytes)
  if (utf16) return new TextDecoder(utf16).decode(bytes)

  const utf8 = asUtf8(bytes)
  if (utf8 !== null) return utf8

  let best: string | null = null
  let bestShare = -1
  for (const { encoding, walk } of LEGACY) {
    const tally = walk(bytes)
    if (!tally || tally.total === 0) continue
    const share = tally.common / tally.total
    if (share > bestShare) {
      best = encoding
      bestShare = share
    }
  }
  return new TextDecoder(best ?? 'utf-8').decode(bytes)
}
