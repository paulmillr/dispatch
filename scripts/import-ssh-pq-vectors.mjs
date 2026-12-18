// Offline fixture generator only. See SSHEngineTests/Primitives/Vectors/README.md for pins and usage.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { gunzipSync } from 'node:zlib';

const root = pathToFileURL(process.argv[2] + '/');
const noble = (path) => import(new URL(path, root));
const { ml_kem768, ml_kem1024 } = await noble('src/ml-kem.ts');
const { ml_dsa65, ml_dsa87 } = await noble('src/ml-dsa.ts');
const hybrids = await noble('src/hybrid.ts');
const { p256, p384 } = await noble('node_modules/@noble/curves/nist.js');
const { ed25519, x25519 } = await noble('node_modules/@noble/curves/ed25519.js');

const read = (file) => readFileSync(new URL('test/vectors/' + file, root));
function wycheproof(name) {
    const file = 'acvp-vectors/wycheproof/testvectors_v1/' + name + '_test.json.gz';
    return JSON.parse(gunzipSync(read(file))).testGroups;
}

const hex = (s) => Buffer.from(s, 'hex');
const base64 = (bytes) => Buffer.from(bytes).toString('base64');
const join = (...parts) => Buffer.concat(parts);
const hash = (name, data) => createHash(name).update(data).digest();
function ssh(value) {
    const size = Buffer.alloc(4);
    size.writeUInt32BE(value.length);
    return join(size, Buffer.from(value));
}

// Only retain the inputs and digests of the published public keys. No expanded private keys.
const keyGeneration = [];
for (const suite of ['ML-KEM-keyGen-FIPS203', 'ML-DSA-keyGen-FIPS204']) {
    const file = 'acvp-vectors/acvp/' + suite + '/internalProjection.json.gz';
    for (const { parameterSet, tests } of JSON.parse(gunzipSync(read(file))).testGroups) {
        if (!['ML-KEM-768', 'ML-KEM-1024', 'ML-DSA-65', 'ML-DSA-87'].includes(parameterSet)) continue;
        assert.equal(tests.length, 25);
        for (const t of tests) {
            keyGeneration.push({
                parameterSet, tcId: t.tcId, seed: base64(hex(t.seed ?? (t.d + t.z))),
                publicKeySHA256: base64(hash('sha256', hex(t.pk ?? t.ek))),
            });
        }
    }
}

// The fixed transcript and host key in KeyExchangeTests.swift.
const transcript = join(
    ssh('SSH-2.0-Client'), ssh('SSH-2.0-Server'),
    ssh([20, ...Buffer.alloc(30, 1)]), ssh([20, ...Buffer.alloc(40, 2)]),
    ssh(join(ssh('ssh-ed25519'), ssh(ed25519.getPublicKey(Buffer.alloc(32, 0x51)))))
);
const exchanges = [];
for (const [name, algorithm, hybrid, kem, curve, digest] of [
    ['MLKEM768X25519', 'mlkem768x25519-sha256', hybrids.ml_kem768_x25519, ml_kem768, x25519, 'sha256'],
    ['MLKEM768P256', 'mlkem768nistp256-sha256', hybrids.ml_kem768_p256, ml_kem768, p256, 'sha256'],
    ['MLKEM1024P384', 'mlkem1024nistp384-sha384', hybrids.ml_kem1024_p384, ml_kem1024, p384, 'sha384'],
]) {
    const rows = JSON.parse(read('hybrids/test-vectors-' + name + '.json'));
    assert.equal(rows.length, 10);
    for (const [index, t] of rows.entries()) {
        // Confirm the source vector under its original combiner before adapting it for SSH.
        const keys = hybrid.keygen(hex(t.seed));
        assert.equal(Buffer.from(keys.publicKey).toString('hex'), t.pk);
        assert.equal(Buffer.from(hybrid.decapsulate(hex(t.ct), keys.secretKey)).toString('hex'), t.ss);
        // All selected NIST vectors accept the first scalar from the SHAKE256 stream.
        const random = createHash('shake256', { outputLength: 64 + curve.lengths.secretKey })
            .update(hex(t.seed)).digest();
        const scalar = random.subarray(64);
        const point = curve === x25519 ? curve.getPublicKey(scalar) : curve.getPublicKey(scalar, false);
        const serverPoint = hex(t.ct).subarray(kem.lengths.cipherText);
        const shared = curve.getSharedSecret(scalar, serverPoint);
        const classical = curve === x25519 ? shared : shared.subarray(1);

        function add(source, seed, pk, ct, expected) {
            const pair = kem.keygen(seed);
            assert.deepEqual(join(pair.publicKey, point), pk);
            const quantum = kem.decapsulate(ct.subarray(0, kem.lengths.cipherText), pair.secretKey);
            if (expected) assert.deepEqual(Buffer.from(quantum), expected);
            const secret = ssh(hash(digest, join(quantum, classical)));
            exchanges.push({
                source, algorithm, random: base64(join(seed, scalar)),
                initSHA256: base64(hash('sha256', join(Buffer.of(30), ssh(pk)))),
                reply: base64(ct), encodedSecret: base64(secret),
                exchangeHash: base64(hash(digest, join(transcript, ssh(pk), ssh(ct), secret))),
            });
        }
        add(name + '[' + index + ']', random.subarray(0, 64), hex(t.pk), hex(t.ct));
        if (index === 0 && curve !== x25519) {
            // Wycheproof's Strcmp case requires implicit rejection. Keep the same ECDH component.
            const file = kem === ml_kem768 ? 'mlkem_768' : 'mlkem_1024';
            const w = wycheproof(file)[0].tests[0];
            assert.equal(w.tcId, 1);
            assert.deepEqual(w.flags, ['Strcmp']);
            add(file + ' tcId 1', hex(w.seed), join(hex(w.ek), point), join(hex(w.c), serverPoint), hex(w.K));
        }
    }
}

const signatures = [];
for (const [level, dsa, ids] of [[65, ml_dsa65, [1, 3, 18, 84]], [87, ml_dsa87, [1, 3, 20, 77]]]) {
    const file = 'mldsa_' + level;
    const algorithm = 'ssh-mldsa-' + level;
    const key = wycheproof(file + '_sign_seed')[0];
    const groups = wycheproof(file + '_verify');
    assert.equal(key.publicKey, groups[0].publicKey);
    for (const id of ids) {
        const group = groups.find(g => g.tests.some(t => t.tcId === id));
        const t = group.tests.find(t => t.tcId === id);
        const pk = hex(group.publicKey), sig = hex(t.sig), msg = hex(t.msg);
        assert.equal(dsa.verify(sig, msg, pk, { context: hex(t.ctx ?? '') }), t.result === 'valid');
        // Standalone SSH signatures always use the empty context.
        const valid = t.result === 'valid' && !t.ctx;
        assert.equal(dsa.verify(sig, msg, pk), valid);
        signatures.push({
            source: file + ' tcId ' + id + ' ' + t.comment, algorithm, valid,
            pkcs8: id === 1 ? base64(hex(key.privateKeyPkcs8)) : undefined,
            publicBlob: base64(join(ssh(algorithm), ssh(pk))), message: base64(msg),
            signatureBlob: base64(join(ssh(algorithm), ssh(sig))),
        });
    }
}

// Noble has no SSH composite fixture. Generate a deterministic one with its individual signers.
function mpint(bytes) {
    while (bytes.length && bytes[0] === 0) bytes = bytes.subarray(1);
    return ssh(bytes[0] >= 128 ? join(Buffer.of(0), bytes) : bytes);
}
const algorithm = 'ssh-mldsa87-p384';
const message = Buffer.from('fictional SSH authentication request');
const context = Buffer.from('COMPSIG-MLDSA87-ECDSA-P384-SHA512');
const representative = join(Buffer.from('CompositeAlgorithmSignatures2025'), context, Buffer.of(0), hash('sha512', message));
const ml = ml_dsa87.keygen(Buffer.alloc(32, 7));
const ec = Buffer.alloc(48, 9);
const pq = ml_dsa87.sign(representative, ml.secretKey, { context, extraEntropy: false });
const rs = p384.sign(representative, ec, { prehash: true, extraEntropy: false });
signatures.push({
    source: 'Noble ML-DSA-87 + P-384', algorithm, valid: true,
    publicBlob: base64(join(ssh(algorithm), ssh(join(ml.publicKey, ssh(p384.getPublicKey(ec, false)))))),
    message: base64(message),
    signatureBlob: base64(join(ssh(algorithm), ssh(join(pq, mpint(rs.subarray(0, 48)), mpint(rs.subarray(48)))))),
});

console.log(JSON.stringify({ keyGeneration, exchanges, signatures }, null, 2));
