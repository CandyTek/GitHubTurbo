package io.github.candytek.turbo;

import java.util.Arrays;

/** Only DNS packets to the private resolver reach the Android DNS bridge. */
final class DnsPacket {
    static final String CLIENT = "198.18.0.1";
    static final String SERVER = "198.18.0.2";
    static final int MTU = 8192;
    final byte[] query;
    private final byte[] addresses;
    private final int port;

    private DnsPacket(byte[] packet, int header, int size) {
        addresses = Arrays.copyOfRange(packet, 12, 20);
        port = u16(packet, header);
        query = Arrays.copyOfRange(packet, header + 8, size);
    }

    static DnsPacket parse(byte[] data, int size) {
        if (size < 40 || size > data.length || size > MTU || (data[0] & 0xf0) != 0x40
                || data[9] != 17 || u16(data, 2) != size || (u16(data, 6) & 0xbfff) != 0
                || u16(data, 16) != 0xc612 || u16(data, 18) != 2) return null;
        int header = (data[0] & 15) * 4;
        if (header < 20 || header + 20 > size || u16(data, header) == 0
                || u16(data, header + 2) != 53 || u16(data, header + 4) != size - header
                || (data[header + 10] & 0x80) != 0 || u16(data, header + 12) != 1) return null;
        return new DnsPacket(data, header, size);
    }

    byte[] reply(byte[] answer) {
        if (answer == null || answer.length < 12 || answer.length + 28 > MTU
                || (answer[2] & 0x80) == 0) answer = failure();
        byte[] out = new byte[28 + answer.length];
        out[0] = 0x45;
        put(out, 2, out.length);
        out[8] = 64;
        out[9] = 17;
        System.arraycopy(addresses, 4, out, 12, 4);
        System.arraycopy(addresses, 0, out, 16, 4);
        put(out, 10, checksum(out));
        put(out, 20, 53);
        put(out, 22, port);
        put(out, 24, answer.length + 8);
        // IPv4 allows a zero UDP checksum. Restore the caller's ID because the
        // platform resolver may have rewritten it when coalescing queries.
        System.arraycopy(answer, 0, out, 28, answer.length);
        put(out, 28, u16(query, 0));
        return out;
    }

    private byte[] failure() {
        byte[] error = query.clone();
        error[2] = (byte) (0x80 | (query[2] & 1));
        error[3] = (byte) 0x82; // SERVFAIL, recursion available
        return error;
    }

    static int u16(byte[] data, int index) {
        return ((data[index] & 255) << 8) | (data[index + 1] & 255);
    }

    private static void put(byte[] data, int index, int value) {
        data[index] = (byte) (value >>> 8);
        data[index + 1] = (byte) value;
    }

    static int checksum(byte[] data) {
        int sum = 0;
        for (int i = 0; i < 20; i += 2) sum += u16(data, i);
        while ((sum >>> 16) != 0) sum = (sum & 65535) + (sum >>> 16);
        return (~sum) & 65535;
    }
}
