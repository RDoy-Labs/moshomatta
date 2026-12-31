import { createCipheriv, createDecipheriv, randomBytes } from 'node:crypto'
import { readFileSync, writeFileSync } from 'node:fs'

const [mode, input, output] = process.argv.slice(2)
const { OPENCODE_SESSION_KEY, GITHUB_REPOSITORY_ID, ISSUE } = process.env
const key = Buffer.from(OPENCODE_SESSION_KEY ?? '', 'base64')
if (key.length !== 32 || !GITHUB_REPOSITORY_ID || !ISSUE) {
  throw new Error('Set OPENCODE_SESSION_KEY to a base64-encoded 32-byte random key and supply repository and issue IDs.')
}

// Bind every snapshot to its repository and issue. Layout: nonce | tag | ciphertext.
const context = Buffer.from(`opencode:v1:${GITHUB_REPOSITORY_ID}:${ISSUE}`)
const data = readFileSync(input)
let result
if (mode === 'encrypt') {
  const nonce = randomBytes(12)
  const cipher = createCipheriv('aes-256-gcm', key, nonce)
  cipher.setAAD(context)
  const ciphertext = Buffer.concat([cipher.update(data), cipher.final()])
  result = Buffer.concat([nonce, cipher.getAuthTag(), ciphertext])
} else if (mode === 'decrypt') {
  const cipher = createDecipheriv('aes-256-gcm', key, data.subarray(0, 12))
  cipher.setAAD(context)
  cipher.setAuthTag(data.subarray(12, 28))
  result = Buffer.concat([cipher.update(data.subarray(28)), cipher.final()])
} else {
  throw new Error('Expected encrypt or decrypt')
}
writeFileSync(output, result, { mode: 0o600, flag: 'wx' })
