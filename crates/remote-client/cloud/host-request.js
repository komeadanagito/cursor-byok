//! Verifies T3 host fingerprints and matching codes independently of the relay's display data.
const CODE_ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

const hash = async value => new Uint8Array(
  await crypto.subtle.digest("SHA-256", typeof value === "string" ? new TextEncoder().encode(value) : value),
);

export async function hostKeyThumbprint(pem) {
  const body = pem?.replace(/\\n/gu,"\n").replace(/-----(BEGIN|END) PUBLIC KEY-----/gu,"").replace(/\s+/gu,"");
  if (!body || body.length > 4096) return null;
  try {
    const der = Uint8Array.from(atob(body),char => char.charCodeAt(0));
    return btoa(String.fromCharCode(...await hash(der))).replaceAll("+","-").replaceAll("/","_").replace(/=+$/,"");
  } catch {
    return null;
  }
}

export async function hostRequestCode({requestId,hostKeyThumbprint}) {
  const digest = await hash("t3-host-request-code-v1:" + requestId + ":" + hostKeyThumbprint);
  let bits = 0n;
  for (const byte of digest.subarray(0,5)) bits = (bits << 8n) | BigInt(byte);
  let code = "";
  for (let shift = 35n; shift >= 0n; shift -= 5n) code += CODE_ALPHABET[Number((bits >> shift) & 31n)];
  return code.slice(0,4) + "-" + code.slice(4);
}

export async function verifiedHostRequestCode(request) {
  const thumbprint = await hostKeyThumbprint(request.environmentPublicKey);
  if (!thumbprint || thumbprint !== request.hostKeyThumbprint) return null;
  const code = await hostRequestCode(request);
  return request.code === undefined || code === request.code ? code : null;
}
