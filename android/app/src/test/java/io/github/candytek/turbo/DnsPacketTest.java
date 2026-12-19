package io.github.candytek.turbo;

import org.junit.Test;

import java.util.Arrays;
import java.util.Random;
import static org.junit.Assert.*;

public final class DnsPacketTest {
    private static byte[] sample() {
        byte[] query = {0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 7,
                'e','x','a','m','p','l','e', 3,'o','r','g',0,0,1,0,1};
        byte[] packet = new byte[28 + query.length];
        packet[0] = 0x45;
        packet[3] = (byte) packet.length;
        packet[6] = 0x40;
        packet[8] = 64;
        packet[9] = 17;
        packet[12] = packet[16] = (byte)198;
        packet[13] = packet[17] = 18;
        packet[15] = 1;
        packet[19] = 2;
        packet[20] = (byte) 230;
        packet[21] = 51;
        packet[23] = 53;
        packet[25] = (byte)(query.length + 8);
        System.arraycopy(query,0,packet,28,query.length);
        return packet;
    }

    @Test public void replyRestoresTransactionIdAndPorts() {
        byte[] input = sample();
        DnsPacket parsed = DnsPacket.parse(input, input.length);
        assertNotNull(parsed);
        byte[] answer = parsed.query.clone();
        answer[0] = answer[1] = 0;
        answer[2] = (byte)0x81;
        answer[3] = (byte)0x80;
        byte[] out = parsed.reply(answer);
        assertEquals(out.length, DnsPacket.u16(out,2));
        assertEquals(0, DnsPacket.checksum(out));
        assertArrayEquals(Arrays.copyOfRange(input,16,20), Arrays.copyOfRange(out,12,16));
        assertArrayEquals(Arrays.copyOfRange(input,12,16), Arrays.copyOfRange(out,16,20));
        assertEquals(53, DnsPacket.u16(out,20));
        assertEquals(DnsPacket.u16(input,20), DnsPacket.u16(out,22));
        assertEquals(answer.length + 8, DnsPacket.u16(out,24));
        assertEquals(0x1234, DnsPacket.u16(out,28));
        assertEquals(0x8180, DnsPacket.u16(out,30));
        assertEquals(0, DnsPacket.u16(answer,0));
    }

    @Test public void failureIsExplicitAndDoesNotLoop() {
        byte[] input = sample();
        DnsPacket packet = DnsPacket.parse(input, input.length);
        assertNotNull(packet);
        for (byte[] bad : new byte[][]{null, new byte[2], new byte[DnsPacket.MTU], packet.query}) {
            byte[] out = packet.reply(bad);
            assertEquals(input.length, out.length);
            assertEquals(0x1234, DnsPacket.u16(out,28));
            assertEquals(0x8182, DnsPacket.u16(out,30));
            assertNull(DnsPacket.parse(out,out.length));
        }
    }

    @Test public void rejectsMalformedAndNonDnsTraffic() {
        byte[] input = sample();
        for (int n = -1; n < input.length; n++) assertNull(DnsPacket.parse(input,n));
        assertNull(DnsPacket.parse(input,input.length + 1));
        for (int[] change : new int[][]{{0,0x65},{0,0x44},{0,0x4f},{3,5},{6,32},{7,1},
                {9,6},{19,3},{23,80},{24,4},{25,0},{30,0x81},{33,2}}) {
            byte[] broken = input.clone();
            broken[change[0]] = (byte)change[1];
            assertNull("byte " + change[0], DnsPacket.parse(broken,broken.length));
        }
        Random rng = new Random(45);
        byte[] bytes = new byte[16384];
        for (int i = 0; i < 400; i++) {
            rng.nextBytes(bytes);
            assertNull(DnsPacket.parse(bytes,rng.nextInt(bytes.length)));
        }
    }

    @Test public void sizesAndProgressHandleUnknownLengthAndLargeFiles() {
        assertEquals("0 B", Format.bytes(-1));
        assertEquals("1.5 KiB", Format.bytes(1536));
        assertEquals("5.0 GiB", Format.bytes(5L << 30));
        assertEquals(0, Format.percent(23,0));
        assertEquals(100, Format.percent(Long.MAX_VALUE,Long.MAX_VALUE));
        assertEquals(99, Format.percent(999,1000));
        assertEquals("101:00:02", Format.duration(101 * 3600 + 2));
    }
}
