package io.github.candytek.turbo;

import android.content.Context;
import android.content.SharedPreferences;
import android.os.ParcelFileDescriptor;
import android.system.Os;
import android.system.OsConstants;
import android.system.StructPollfd;

import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.platform.app.InstrumentationRegistry;

import org.json.JSONObject;
import org.junit.After;
import org.junit.Before;
import org.junit.Test;
import org.junit.runner.RunWith;

import java.io.ByteArrayOutputStream;
import java.io.FileDescriptor;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import java.security.cert.Certificate;
import java.security.cert.CertificateFactory;
import java.util.Arrays;
import java.util.Collections;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;

import javax.net.ssl.SNIHostName;
import javax.net.ssl.SSLContext;
import javax.net.ssl.SSLParameters;
import javax.net.ssl.SSLSocket;
import javax.net.ssl.TrustManagerFactory;

import static org.junit.Assert.*;

/** All packets and TLS handshakes stay on the test device. No VPN permission. */
@RunWith(AndroidJUnit4.class)
public final class CoreDeviceTest {
    private Context context;
    private SharedPreferences prefs;
    private boolean enhanced;
    private int previous;

    @Before public void setup() throws Exception {
        context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        assertTrue(context.getPackageName().endsWith(".dev"));
        assertFalse(TurboService.state.active());
        prefs = NativeCore.settings(context);
        enhanced = prefs.getBoolean("enhanced", false);
        previous = prefs.getInt(Access.MODE, -1);
        prefs.edit().putInt(Access.MODE,Access.LOCAL).putBoolean("enhanced",false).commit();
        NativeCore.request("shutdown");
    }

    @After public void teardown() throws Exception {
        if (prefs != null) {
            NativeCore.request("shutdown");
            SharedPreferences.Editor reset = prefs.edit().putBoolean("enhanced", enhanced);
            if (previous < 0) reset.remove(Access.MODE);
            else reset.putInt(Access.MODE, previous);
            reset.commit();
        }
    }

    private static Socket local() throws IOException {
        Socket socket = new Socket();
        socket.connect(new InetSocketAddress("127.0.0.1",18080), 2000);
        socket.setSoTimeout(3500);
        return socket;
    }

    private static String issue(Socket socket, String method, String destination) throws IOException {
        String msg = method + " " + destination + " HTTP/1.1\r\nHost: " + destination + "\r\n\r\n";
        socket.getOutputStream().write(msg.getBytes(StandardCharsets.US_ASCII));
        InputStream in = socket.getInputStream();
        ByteArrayOutputStream result = new ByteArrayOutputStream();
        while (result.size() < 2048) {
            int c = in.read();
            if (c == -1) break;
            result.write(c);
            if (c == '\n' && result.toString("US-ASCII").endsWith("\r\n\r\n")) break;
        }
        return result.toString("US-ASCII");
    }

    @Test public void offlineUrlAndEngineBoundaries() throws Exception {
        assertEquals("demo-HEAD.zip", NativeCore.request("describe","url",
                "https://github.com/team/demo.git").getString("name"));
        assertEquals("工具.zip", NativeCore.request("describe","url",
                "https://github.com/team/demo/releases/latest/download/%E5%B7%A5%E5%85%B7.zip").getString("name"));
        for (String bad : new String[]{"https://api.github.com/repos/team/demo",
                "https://evil.invalid/github.com/a/b", "http://github.com/a/b", "https://github.com:88/a/b"}) {
            try { NativeCore.request("describe","url",bad); fail("rejected URL expected"); }
            catch (IOException e) { assertEquals("url", e.getMessage()); }
        }
        for (int cycle=0; cycle<3; cycle++) {
            JSONObject status = NativeCore.configure(context, "start");
            assertFalse(status.getBoolean("proxy"));
            assertFalse(status.getBoolean("enhanced"));
            assertEquals(0, status.getLong("accepted"));
            assertTrue(status.isNull("download"));
            assertFalse(status.getJSONObject("options").getBoolean("release_api_fallback"));
            assertFalse(status.getJSONObject("options").getBoolean("prewarm"));
            assertFalse(status.getJSONObject("options").getBoolean("host_sources"));
            assertFalse(status.getJSONObject("options").getBoolean("segmented_downloads"));
            try {
                NativeCore.request("download","url","https://github.com/test/test","fd",-1);
                fail("bad descriptor accepted");
            } catch (IOException e) { assertEquals("file",e.getMessage()); }
            assertTrue(NativeCore.request("proxy").getBoolean("proxy"));
            try (Socket client = local()) { assertTrue(issue(client,"GET","/api/status").startsWith("HTTP/1.1 405")); }
            try (Socket client = local()) { assertTrue(issue(client,"CONNECT","example.org:443").startsWith("HTTP/1.1 403")); }
            assertEquals(2, NativeCore.request("network").getLong("accepted"));
            assertFalse(NativeCore.request("disconnect").getBoolean("proxy"));
            assertTrue(NativeCore.request("shutdown").getBoolean("ok"));
        }
    }

    @Test public void enhancedHandshakeUsesOnlyAppLocalCertificate() throws Exception {
        prefs.edit().putBoolean("enhanced", true).commit();
        assertTrue(NativeCore.configure(context,"start").getBoolean("enhanced"));
        NativeCore.request("proxy");
        CertificateFactory parser = CertificateFactory.getInstance("X.509");
        Certificate cert;
        try (InputStream in = new FileInputStream(NativeCore.certificate(context))) {
            cert = parser.generateCertificate(in);
        }
        KeyStore trust = KeyStore.getInstance(KeyStore.getDefaultType());
        trust.load(null);
        trust.setCertificateEntry("app",cert);
        TrustManagerFactory managers = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm());
        managers.init(trust);
        SSLContext tls = SSLContext.getInstance("TLS");
        tls.init(null,managers.getTrustManagers(),null);
        try (Socket client = local()) {
            assertTrue(issue(client,"CONNECT","github.com:443").startsWith("HTTP/1.1 200"));
            try (SSLSocket peer = (SSLSocket)tls.getSocketFactory().createSocket(client,"github.com",443,true)) {
                SSLParameters params = peer.getSSLParameters();
                params.setServerNames(Collections.singletonList(new SNIHostName("github.com")));
                params.setEndpointIdentificationAlgorithm("HTTPS");
                peer.setSSLParameters(params);
                peer.startHandshake();
                assertTrue(peer.getSession().isValid());
            }
        }
        assertEquals(0, NativeCore.request("status").getInt("routes"));
    }

    private static byte[] query(String domain) {
        ByteArrayOutputStream packet = new ByteArrayOutputStream();
        byte[] header = {18,52,1,0,0,1,0,0,0,0,0,0};
        packet.write(header,0,header.length);
        for (String label : domain.split("\\.")) {
            byte[] part = label.getBytes(StandardCharsets.US_ASCII);
            packet.write(part.length);
            packet.write(part,0,part.length);
        }
        packet.write(0); packet.write(0); packet.write(1); packet.write(0); packet.write(1);
        return packet.toByteArray();
    }

    @Test public void jniClassifierAndOfflineFallback() {
        byte[] target = query("github.com");
        assertTrue(NativeCore.isTarget(target));
        assertFalse(NativeCore.isTarget(query("github.com.example.org")));
        assertFalse(NativeCore.isTarget(new byte[]{0,1,2}));
        assertNull(NativeCore.resolve(query("example.org")));
        assertNull(NativeCore.resolve(target)); // engine off
        target[target.length - 3] = 16;
        assertFalse(NativeCore.isTarget(target));
    }

    private static byte[] datagram(byte[] question) {
        byte[] request = new byte[28 + question.length];
        request[0] = 0x45;
        request[3] = (byte)request.length;
        request[8] = 64;
        request[9] = 17;
        request[12] = request[16] = (byte)198;
        request[13] = request[17] = 18;
        request[15] = 1;
        request[19] = 2;
        request[20] = 25;
        request[21] = 35;
        request[23] = 53;
        request[25] = (byte)(question.length+8);
        System.arraycopy(question,0,request,28,question.length);
        return request;
    }

    private static byte[] exchange(ParcelFileDescriptor peer, byte[] packet) throws Exception {
        StructPollfd fd = new StructPollfd();
        fd.fd = peer.getFileDescriptor();
        fd.events = (short)OsConstants.POLLIN;
        Os.write(fd.fd,packet,0,packet.length);
        assertEquals(1, Os.poll(new StructPollfd[]{fd}, 3000));
        byte[] bytes = new byte[DnsPacket.MTU];
        int size = Os.read(fd.fd,bytes,0,bytes.length);
        assertTrue(size > 28);
        assertEquals(0,DnsPacket.checksum(bytes));
        assertEquals(0x1234,DnsPacket.u16(bytes,28));
        return Arrays.copyOf(bytes,size);
    }

    private static ParcelFileDescriptor[] tunnelPair() throws Exception {
        FileDescriptor tun = new FileDescriptor();
        FileDescriptor peer = new FileDescriptor();
        Os.socketpair(OsConstants.AF_UNIX, OsConstants.SOCK_DGRAM | OsConstants.SOCK_NONBLOCK,
                0, tun, peer);
        try {
            return new ParcelFileDescriptor[]{ParcelFileDescriptor.dup(tun), ParcelFileDescriptor.dup(peer)};
        } finally {
            Os.close(tun);
            Os.close(peer);
        }
    }

    @Test public void appVpnUsesPrivateDnsPairAndNeverEnablesTheCaProxy() throws Exception {
        prefs.edit().putInt(Access.MODE,Access.APPS).putBoolean("enhanced",true).commit();
        assertFalse(NativeCore.configure(context,"start").getBoolean("enhanced"));
        try {
            NativeCore.request("app_vpn","tun",-1,"dns",-1);
            fail("invalid descriptor accepted");
        } catch (IOException expected) { assertEquals("vpn",expected.getMessage()); }
        for (int round = 0; round < 3; round++) {
            ParcelFileDescriptor[] pair = tunnelPair();
            AtomicInteger forwarded = new AtomicInteger();
            AtomicBoolean unexpected = new AtomicBoolean();
            try (ParcelFileDescriptor peer = pair[1];
                 DnsBridge bridge = DnsBridge.routed(pair[0], (packet,signal,reply) -> {
                     forwarded.incrementAndGet();
                     reply.send(null);
                 }, () -> unexpected.set(true))) {
                JSONObject initial = NativeCore.request("status");
                assertTrue(initial.getBoolean("app_vpn"));
                assertFalse(initial.getBoolean("proxy"));
                try {
                    NativeCore.request("proxy");
                    fail("local listener was allowed alongside VPN");
                } catch (IOException expected) { assertEquals("port",expected.getMessage()); }
                byte[] q = query("api.github.com");
                byte[] out = exchange(peer, datagram(q));
                assertEquals(1, DnsPacket.u16(out,34));
                assertArrayEquals(new byte[]{(byte)198,18,1,2}, Arrays.copyOfRange(out, out.length-4, out.length));
                for (int type : new int[]{28, 64, 65}) {
                    q[q.length-3] = (byte)type;
                    assertEquals(0,DnsPacket.u16(exchange(peer,datagram(q)),34));
                }
                assertEquals(0,forwarded.get());
                byte[] unrelated = exchange(peer, datagram(query("example.org")));
                assertEquals(0x8182,DnsPacket.u16(unrelated,30));
                assertEquals(1,forwarded.get());
                JSONObject stats = NativeCore.request("status");
                assertEquals(4, stats.getLong("vpn_dns"));
                assertEquals(0, stats.getLong("vpn_opened"));
                assertEquals(0, stats.getLong("vpn_received"));
                for (String field : new String[]{"vpn_slow", "vpn_switched", "vpn_retained", "vpn_retired"}) {
                    assertEquals(field, 0, stats.getLong(field));
                }
                assertEquals(0, stats.getLong("routes"));
                assertFalse(unexpected.get());
            } finally {
                assertFalse(NativeCore.request("disconnect").getBoolean("app_vpn"));
            }
        }
    }

    @Test public void tunnelRoundTripAndCancellationWithoutVpnPermission() throws Exception {
        byte[] question = query("example.org");
        byte[] request = datagram(question);
        ParcelFileDescriptor[] socket = ParcelFileDescriptor.createSocketPair();
        AtomicInteger count = new AtomicInteger();
        AtomicBoolean unexpected = new AtomicBoolean();
        CountDownLatch held = new CountDownLatch(1);
        CountDownLatch cancelled = new CountDownLatch(1);
        try (ParcelFileDescriptor peer = socket[1]) {
            try (DnsBridge bridge = new DnsBridge(socket[0], (q, signal, callback) -> {
                if (!Arrays.equals(question,q)) unexpected.set(true);
                if (count.incrementAndGet() == 1) {
                    byte[] answer = q.clone();
                    answer[0] = 0;
                    answer[2] = (byte)0x81;
                    answer[3] = (byte)0x83;
                    callback.send(answer);
                } else {
                    signal.setOnCancelListener(cancelled::countDown);
                    held.countDown();
                }
            }, () -> unexpected.set(true))) {
                byte[] out = exchange(peer,request);
                assertEquals(request.length,out.length);
                assertEquals(0x8183,DnsPacket.u16(out,30));
                Os.write(peer.getFileDescriptor(),request,0,request.length);
                assertTrue(held.await(3,TimeUnit.SECONDS));
            }
            assertTrue(cancelled.await(3,TimeUnit.SECONDS));
            assertFalse(unexpected.get());
        }
    }
}
