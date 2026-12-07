// SHA-256 (FIPS 180-4). Apple uses its system implementation; the portable rounds keep the runtime dependency-free.
#if canImport(CryptoKit)
import CryptoKit
#endif

public enum WireSHA256 {
    /// Independent inputs in order, retaining the selected system or portable implementation.
    public static func batch(_ data: [[UInt8]]) -> [[UInt8]] { data.map(hash) }

    public static func hash(_ bytes: [UInt8]) -> [UInt8] {
        #if canImport(CryptoKit)
        var hash = CryptoKit.SHA256()
        bytes.withUnsafeBytes { hash.update(bufferPointer: $0) }
        return Array(hash.finalize())
        #else
        return plain(bytes)
        #endif
    }

    static let k: [UInt32] = [
        0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
        0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
        0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
        0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
        0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
        0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
        0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
        0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2,
    ]

    static func rotate(_ word: UInt32,_ bits: UInt32) -> UInt32 { word >> bits | word << (32-bits) }

    static func compress(_ state: inout [UInt32],_ bytes: [UInt8],_ offset: Int) {
        var words = [UInt32](repeating: 0,count: 64)
        for i in 0..<16 {
            let at = offset+4*i
            words[i] = UInt32(bytes[at]) << 24 | UInt32(bytes[at+1]) << 16 | UInt32(bytes[at+2]) << 8 | UInt32(bytes[at+3])
        }
        for i in 16..<64 {
            let a = words[i-15]
            let b = words[i-2]
            let x = rotate(a,7) ^ rotate(a,18) ^ (a >> 3)
            let y = rotate(b,17) ^ rotate(b,19) ^ (b >> 10)
            words[i] = words[i-16] &+ x &+ words[i-7] &+ y
        }
        var v = state
        for i in 0..<64 {
            let x = rotate(v[4],6) ^ rotate(v[4],11) ^ rotate(v[4],25)
            let a = v[7] &+ x &+ ((v[4]&v[5]) ^ (~v[4]&v[6])) &+ k[i] &+ words[i]
            let y = rotate(v[0],2) ^ rotate(v[0],13) ^ rotate(v[0],22)
            let b = y &+ ((v[0]&v[1]) ^ (v[0]&v[2]) ^ (v[1]&v[2]))
            v = [a &+ b,v[0],v[1],v[2],v[3] &+ a,v[4],v[5],v[6]]
        }
        for i in 0..<8 { state[i] &+= v[i] }
    }

    /// Portable implementation, also used to check the selected implementation in tests.
    static func plain(_ bytes: [UInt8]) -> [UInt8] {
        var state: [UInt32] = [0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19]
        let whole = bytes.count/64*64
        for at in stride(from: 0,to: whole,by: 64) { compress(&state,bytes,at) }
        let rest = bytes.count-whole
        var tail = [UInt8](repeating: 0,count: rest < 56 ? 64 : 128)
        tail.replaceSubrange(0..<rest,with: bytes[whole...])
        tail[rest] = 0x80
        precondition(UInt64(bytes.count) <= UInt64.max/8,"SHA-256 bit length fits u64")
        let bits = UInt64(bytes.count)*8
        for i in 0..<8 { tail[tail.count-1-i] = UInt8(truncatingIfNeeded: bits >> (8*i)) }
        for at in stride(from: 0,to: tail.count,by: 64) { compress(&state,tail,at) }
        return state.flatMap { word in (0..<4).map { UInt8(truncatingIfNeeded: word >> (8*(3-$0))) } }
    }
}
