// Puts files into one ZIP, for browsers that save only one at a time.

const table = Uint32Array.from({ length: 256 }, (_, n) => {
    for (let k = 0; k < 8; k++) n = n & 1 ? 0xEDB88320 ^ (n >>> 1) : n >>> 1;
    return n;
});
function crc(data) {
    let c = ~0;
    for (let i = 0; i < data.length; i++) c = table[(c ^ data[i]) & 255] ^ (c >>> 8);
    return ~c >>> 0;
}
async function smaller(data) {
    try {
        const packed = new Blob([data]).stream().pipeThrough(new CompressionStream("deflate-raw"));
        return [8, new Uint8Array(await new Response(packed).arrayBuffer())];
    } catch { return [0, data]; }
}

/** `files`: `[name, Uint8Array]` each */
export async function zip(files) {
    const parts = [], index = [], now = new Date();
    const time = now.getHours() << 11 | now.getMinutes() << 5 | now.getSeconds() >> 1;
    const day = now.getFullYear() - 1980 << 9 | now.getMonth() + 1 << 5 | now.getDate();
    let at = 0;
    for (const [name, data] of files) {
        const [how, packed] = await smaller(data), title = new TextEncoder().encode(name);
        // The same in front of the file and in the list at the end
        const about = (list) => {
            const v = new DataView(new ArrayBuffer(list ? 46 : 30)), from = list ? 6 : 4;
            v.setUint32(0, list ? 0x02014b50 : 0x04034b50, true);
            if (list) v.setUint16(4, 20, true);
            [20, 0x800, how, time, day].forEach((n, i) => v.setUint16(from + i * 2, n, true));
            [crc(data), packed.length, data.length].forEach((n, i) => v.setUint32(from + 10 + i * 4, n, true));
            v.setUint16(from + 22, title.length, true);
            if (list) v.setUint32(42, at, true);
            return new Uint8Array(v.buffer);
        };
        index.push(about(true), title);
        parts.push(about(false), title, packed);
        at += 30 + title.length + packed.length;
    }
    const size = index.reduce((n, p) => n + p.length, 0), end = new DataView(new ArrayBuffer(22));
    end.setUint32(0, 0x06054b50, true);
    end.setUint16(8, files.length, true);
    end.setUint16(10, files.length, true);
    end.setUint32(12, size, true);
    end.setUint32(16, at, true);
    return new Blob([...parts, ...index, end], { type: "application/zip" });
}
