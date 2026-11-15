// LZ4Block test vectors made with lz4-java, the library Paper 26.3 uses for
// `region-file-compression=lz4` (record compression id 4). Plank's own LZ4Block codec is checked
// against these streams, and the `decode` mode lets the interop test decode streams Plank wrote.
//
// Run it in a throwaway `eclipse-temurin:25-jdk` container with the lz4-java jar from the Paper
// runtime cache (`libraries/at/yawk/lz4/lz4-java/1.10.1/lz4-java-1.10.1.jar`):
//
//   java -cp lz4-java-1.10.1.jar Lz4Gen.java gen <out-dir>
//   java -cp lz4-java-1.10.1.jar Lz4Gen.java decode <in.lz4b> <out.bin>
//
// `gen` writes, with lz4-java's default block size (64 KiB), checksum (XXHash32, seed
// 0x9747B28C) and level:
//   * lz4java_200000.lz4b: pattern(200000), only LZ4 blocks (token 0x26);
//   * lz4java_raw.lz4b: xorshift32(65536, seed 0x12345678) followed by pattern(4464); the first
//     block cannot be compressed, so it is stored RAW (token 0x16), the second is LZ4.
// The inputs are written next to them (`*.bin`) but are not fixtures: tests regenerate them.
//
//   pattern(n)[i]   = (byte) ((i * 7) % 13 + (i / 1000))
//   xorshift32(n)   : x ^= x << 13; x ^= x >>> 17; x ^= x << 5; emit (byte) x   (32-bit int x)

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.Path;

import net.jpountz.lz4.LZ4BlockInputStream;
import net.jpountz.lz4.LZ4BlockOutputStream;

public class Lz4Gen {
  public static void main(String[] args) throws Exception {
    if (args.length == 2 && args[0].equals("gen")) {
      gen(Path.of(args[1]));
    } else if (args.length == 3 && args[0].equals("decode")) {
      decode(Path.of(args[1]), Path.of(args[2]));
    } else {
      System.err.println("usage: Lz4Gen gen <out-dir> | Lz4Gen decode <in.lz4b> <out.bin>");
      System.exit(2);
    }
  }

  static byte[] pattern(int n) {
    byte[] out = new byte[n];
    for (int i = 0; i < n; i++) {
      out[i] = (byte) ((i * 7) % 13 + (i / 1000));
    }
    return out;
  }

  static byte[] xorshift32(int n, int seed) {
    byte[] out = new byte[n];
    int x = seed;
    for (int i = 0; i < n; i++) {
      x ^= x << 13;
      x ^= x >>> 17;
      x ^= x << 5;
      out[i] = (byte) x;
    }
    return out;
  }

  static byte[] compress(byte[] input) throws IOException {
    ByteArrayOutputStream bytes = new ByteArrayOutputStream();
    try (OutputStream out = new LZ4BlockOutputStream(bytes)) {
      out.write(input);
    }
    return bytes.toByteArray();
  }

  static void write(Path dir, String name, byte[] input) throws IOException {
    byte[] stream = compress(input);
    Files.write(dir.resolve(name + ".bin"), input);
    Files.write(dir.resolve(name + ".lz4b"), stream);
    System.out.println(name + ": in=" + input.length + " out=" + stream.length + " tokens=" + tokens(stream));
  }

  /** The token byte of every block, to show which blocks are RAW (0x16) and which LZ4 (0x26). */
  static String tokens(byte[] stream) {
    StringBuilder text = new StringBuilder();
    int at = 0;
    while (at + 21 <= stream.length) {
      int token = stream[at + 8] & 0xFF;
      int compressed = (stream[at + 9] & 0xFF) | (stream[at + 10] & 0xFF) << 8
          | (stream[at + 11] & 0xFF) << 16 | (stream[at + 12] & 0xFF) << 24;
      text.append(String.format("%02x ", token));
      at += 21 + compressed;
    }
    return text.toString().trim();
  }

  static void gen(Path dir) throws IOException {
    Files.createDirectories(dir);
    write(dir, "lz4java_200000", pattern(200000));
    byte[] random = xorshift32(65536, 0x12345678);
    byte[] tail = pattern(4464);
    byte[] raw = new byte[random.length + tail.length];
    System.arraycopy(random, 0, raw, 0, random.length);
    System.arraycopy(tail, 0, raw, random.length, tail.length);
    write(dir, "lz4java_raw", raw);
  }

  static void decode(Path input, Path output) throws IOException {
    try (InputStream in = new LZ4BlockInputStream(Files.newInputStream(input))) {
      byte[] decoded = in.readAllBytes();
      Files.write(output, decoded);
      System.out.println("decoded " + decoded.length + " bytes");
    }
  }
}
