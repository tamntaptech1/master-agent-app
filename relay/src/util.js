export const utf8 = s => new TextEncoder().encode(s);
export const b64 = b => btoa(String.fromCharCode(...new Uint8Array(b)));
export const b64u = b => b64(b).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
export const unb64 = s => Uint8Array.from(atob(s.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0));
export const hash = async s => b64u(await crypto.subtle.digest('SHA-256', utf8(s)));
export const answer = (status, code, extra) => Response.json(code ? { code, ...extra } : {}, { status });

/** The request's JSON object, or null: too big, not announced, not JSON. */
export async function readJson(req, max) {
  const length = Number(req.headers.get('content-length'));
  if (!(length > 0 && length <= max)) return null;
  try {
    const v = JSON.parse(await req.text());
    return v && typeof v === 'object' ? v : null;
  } catch {
    return null;
  }
}
