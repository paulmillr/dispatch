"""Writes the SSH test key every test fixture uses (dispatch-test-key, dispatch-test-key.pub): an Ed25519 key whose
seed is 31 zero bytes and a 2. It is a public test vector, not a secret: anyone can rebuild it, so it authorizes nothing
outside a test fixture. Fixed, so captures and their replays see the same host and login key on every run.
usage: python3 -I test/keys/make.py [DIR] (default: this script's folder); checks itself against RFC 8032's first vector."""
import base64, hashlib, os, struct, sys

# RFC 8032 section 5.1: edwards25519, the public key of a seed.
p = 2**255 - 19
d = -121665 * pow(121666, p - 2, p) % p
def add(P, Q):
    (x1, y1, z1, t1), (x2, y2, z2, t2) = P, Q
    a, b = (y1 - x1) * (y2 - x2) % p, (y1 + x1) * (y2 + x2) % p
    c, e = 2 * t1 * t2 * d % p, 2 * z1 * z2 % p
    e, f, g, h = b - a, e - c, e + c, b + a
    return (e * f % p, g * h % p, f * g % p, e * h % p)
def mul(s, P):
    Q = (0, 1, 1, 0)
    for _ in range(256):
        if s & 1: Q = add(Q, P)
        P, s = add(P, P), s >> 1
    return Q
gy = 4 * pow(5, p - 2, p) % p
gx = pow((gy * gy - 1) * pow(d * gy * gy + 1, p - 2, p), (p + 3) // 8, p)
if (gx * gx - (gy * gy - 1) * pow(d * gy * gy + 1, p - 2, p)) % p: gx = gx * pow(2, (p - 1) // 4, p) % p
if gx & 1: gx = p - gx
G = (gx, gy, 1, gx * gy % p)
def public(seed):
    h = hashlib.sha512(seed).digest()
    a = int.from_bytes(h[:32], 'little') & ((1 << 254) - 8) | (1 << 254)
    x, y, z, _ = mul(a, G)
    zi = pow(z, p - 2, p)
    x, y = x * zi % p, y * zi % p
    return (y | (x & 1) << 255).to_bytes(32, 'little')
assert public(bytes.fromhex('9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60')).hex() == \
    'd75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a', 'RFC 8032 vector 1'

# OpenSSH's key formats (PROTOCOL.key): one unencrypted key, its fixed check ints, the comment, block padding.
def string(b): return struct.pack('>I', len(b)) + b
seed, comment = bytes(31) + b'\x02', b'dispatch-test-key'
pub = public(seed)
blob = string(b'ssh-ed25519') + string(pub)
private = struct.pack('>II', 0x64697370, 0x64697370) + blob + string(seed + pub) + string(comment)
private += bytes(range(1, 1 + (-len(private)) % 8))
body = b'openssh-key-v1\0' + string(b'none') + string(b'none') + string(b'') + struct.pack('>I', 1) + string(blob) + string(private)
text = base64.b64encode(body).decode()
folder = sys.argv[1] if len(sys.argv) > 1 else os.path.dirname(os.path.abspath(__file__))
key = os.path.join(folder, 'dispatch-test-key')
with open(key, 'w') as out:
    out.write('-----BEGIN OPENSSH PRIVATE KEY-----\n' + '\n'.join(text[i:i + 70] for i in range(0, len(text), 70)) + '\n-----END OPENSSH PRIVATE KEY-----\n')
os.chmod(key, 0o600)
with open(key + '.pub', 'w') as out:
    out.write('ssh-ed25519 ' + base64.b64encode(blob).decode() + ' ' + comment.decode() + '\n')
