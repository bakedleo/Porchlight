// Minisign-compatible key generation and signing (prehashed "ED" signatures, BLAKE2b-512).
//   node tools/minisign.mjs keygen                  -> stdout: {"secret":"<b64 40 bytes>","public":"<b64 minisign public key>"}
//   node tools/minisign.mjs sign <file> <version>   -> key (b64 of 40 bytes: key id + Ed25519 seed) on stdin;
//                                                      writes <file>.minisig, trusted comment names the version
//   node tools/minisign.mjs verify <file> <version> <public key file>   -> checks <file>.minisig and the version in it
import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, randomBytes, sign, verify } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";

const PKCS8_PREFIX = Buffer.from("302e020100300506032b657004220420", "hex");

function keyFromSeed(seed) {
    return createPrivateKey({ key: Buffer.concat([PKCS8_PREFIX, seed]), format: "der", type: "pkcs8" });
}
function rawPublic(privateKey) {
    const der = createPublicKey(privateKey).export({ format: "der", type: "spki" });
    return der.subarray(der.length - 32);
}

const [cmd, ...args] = process.argv.slice(2);
if (cmd === "keygen") {
    const { privateKey } = generateKeyPairSync("ed25519");
    const jwk = privateKey.export({ format: "jwk" });
    const seed = Buffer.from(jwk.d, "base64url");
    const id = randomBytes(8);
    const pub = Buffer.concat([Buffer.from("Ed"), id, rawPublic(privateKey)]);
    process.stdout.write(JSON.stringify({ secret: Buffer.concat([id, seed]).toString("base64"), public: pub.toString("base64") }));
} else if (cmd === "sign") {
    const [file, version] = args;
    if (!file || !version) { console.error("usage: sign <file> <version> < key.b64"); process.exit(2); }
    const key = Buffer.from(readFileSync(0, "utf8").trim(), "base64");
    if (key.length !== 40) { console.error("the key must be 40 bytes"); process.exit(2); }
    const id = key.subarray(0, 8), privateKey = keyFromSeed(key.subarray(8));
    const hash = createHash("blake2b512").update(readFileSync(file)).digest();
    const sig = sign(null, hash, privateKey);
    const comment = `timestamp:${Math.floor(Date.now() / 1000)}\tfile:${file.split(/[\\/]/).pop()}\tversion:${version}`;
    const global = sign(null, Buffer.concat([sig, Buffer.from(comment)]), privateKey);
    const idHex = Buffer.from(id).reverse().toString("hex").toUpperCase();
    writeFileSync(file + ".minisig",
        `untrusted comment: signature from Porchlight release key ${idHex}\n` +
        `${Buffer.concat([Buffer.from("ED"), id, sig]).toString("base64")}\n` +
        `trusted comment: ${comment}\n${global.toString("base64")}\n`);
    console.log(`signed ${file} for ${version}`);
} else if (cmd === "verify") {
    const [file, version, pubFile] = args;
    if (!pubFile) { console.error("usage: verify <file> <version> <public key file>"); process.exit(2); }
    const pub = Buffer.from(readFileSync(pubFile, "utf8").trim(), "base64");
    const [, sigLine, commentLine, globalLine] = readFileSync(file + ".minisig", "utf8").split(/\r?\n/);
    const sig = Buffer.from(sigLine, "base64"), comment = commentLine.replace(/^trusted comment: /, "");
    const key = createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: pub.subarray(10).toString("base64url") }, format: "jwk" });
    const hash = createHash("blake2b512").update(readFileSync(file)).digest();
    const ok = sig.subarray(0, 2).toString() === "ED" && sig.subarray(2, 10).equals(pub.subarray(2, 10))
        && verify(null, hash, key, sig.subarray(10))
        && verify(null, Buffer.concat([sig.subarray(10), Buffer.from(comment)]), key, Buffer.from(globalLine, "base64"));
    if (!ok) { console.error("bad signature"); process.exit(1); }
    if (!comment.split("\t").includes("version:" + version)) { console.error("signed for another version: " + comment); process.exit(1); }
} else {
    console.error("usage: keygen | sign <file> <version> | verify <file> <version> <public key file>");
    process.exit(2);
}
