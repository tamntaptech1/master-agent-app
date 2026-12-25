// A certificate chain shaped like Apple's (two P-384 authorities, a P-256 signer, the marker extensions), made anew for each run with
// openssl: no key lives in the repository.
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { X509Certificate, createPrivateKey, sign } from 'node:crypto';

export function chain({ marks = true } = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'ma-certs-'));
  const run = (...args) => execFileSync('openssl', args, { cwd: dir, stdio: ['ignore', 'ignore', 'ignore'] });
  const file = (name, text) => writeFileSync(join(dir, name), text);
  try {
    for (const [name, curve] of [['root', 'secp384r1'], ['int', 'secp384r1'], ['leaf', 'prime256v1']]) run('ecparam', '-name', curve, '-genkey', '-noout', '-out', name + '.key');
    file('root.cnf', '[req]\ndistinguished_name=dn\nx509_extensions=ca\nprompt=no\n[dn]\nCN=Test Root\n[ca]\nbasicConstraints=critical,CA:TRUE\n');
    run('req', '-x509', '-new', '-config', 'root.cnf', '-key', 'root.key', '-sha384', '-days', '30', '-out', 'root.pem');
    file('int.ext', 'basicConstraints=critical,CA:TRUE\n' + (marks ? '1.2.840.113635.100.6.2.1=DER:05:00\n' : ''));
    file('leaf.ext', 'basicConstraints=critical,CA:FALSE\n' + (marks ? '1.2.840.113635.100.6.11.1=DER:05:00\n' : ''));
    for (const [name, by, cn] of [['int', 'root', 'Test Intermediate'], ['leaf', 'int', 'Test Leaf']]) {
      run('req', '-new', '-key', name + '.key', '-subj', '/CN=' + cn, '-out', name + '.csr');
      run('x509', '-req', '-in', name + '.csr', '-CA', by + '.pem', '-CAkey', by + '.key', '-CAcreateserial', '-sha384', '-days', '20', '-extfile', name + '.ext', '-out', name + '.pem');
    }
    const certs = ['leaf', 'int', 'root'].map(n => new X509Certificate(readFileSync(join(dir, n + '.pem'))));
    const key = createPrivateKey(readFileSync(join(dir, 'leaf.key')));
    const x5c = certs.map(c => c.raw.toString('base64'));
    const part = v => Buffer.from(JSON.stringify(v)).toString('base64url');
    return {
      root: certs[2].fingerprint256,
      /** A signed transaction as StoreKit hands it out. */
      jws(transaction, header = {}) {
        const signed = part({ alg: 'ES256', x5c, ...header }) + '.' + part(transaction);
        return signed + '.' + sign('sha256', Buffer.from(signed), { key, dsaEncoding: 'ieee-p1363' }).toString('base64url');
      },
    };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}
