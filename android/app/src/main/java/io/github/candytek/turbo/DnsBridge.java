package io.github.candytek.turbo;

import android.net.ConnectivityManager;
import android.net.DnsResolver;
import android.net.Network;
import android.net.VpnService;
import android.os.CancellationSignal;
import android.os.ParcelFileDescriptor;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.system.StructPollfd;

import java.io.Closeable;
import java.io.FileDescriptor;
import java.io.IOException;
import java.util.Set;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

/** Handles DNS either directly on a DNS-only TUN, or over the private
 * datagram pair used by the native per-application VPN. */
final class DnsBridge implements Closeable {
    interface Fallback {
        void resolve(byte[] query, CancellationSignal signal, Reply callback);
    }
    interface Reply { void send(byte[] data); }

    private final ParcelFileDescriptor tunnel;
    private final Fallback fallback;
    private final boolean apps;
    private final Runnable stopped;
    private final Set<CancellationSignal> queries = ConcurrentHashMap.newKeySet();
    private final ThreadPoolExecutor probes = new ThreadPoolExecutor(4, 4, 15, TimeUnit.SECONDS,
            new ArrayBlockingQueue<>(8));
    private volatile boolean closed;

    static DnsBridge start(VpnService service, boolean apps, Set<String> selected, Runnable stopped) throws Exception {
        ConnectivityManager cm = service.getSystemService(ConnectivityManager.class);
        VpnService.Builder config = service.new Builder()
                .setSession(apps ? "GitHubTurbo · 应用 VPN" : "GitHubTurbo DNS")
                .setMtu(DnsPacket.MTU)
                .addAddress(DnsPacket.CLIENT, 32)
                .addRoute(DnsPacket.SERVER, 32)
                .addDnsServer(DnsPacket.SERVER)
                .allowFamily(OsConstants.AF_INET6)
                .setMetered(false) // Inherit the underlying network’s metered status.
                .setBlocking(false);
        if (apps) {
            // An empty allowlist would mean every UID. Fail closed if a
            // selected package is gone, or if it shares the VPN's own UID.
            if (selected.isEmpty()) throw new IOException("apps");
            for (String name : selected) {
                if (service.getPackageManager().getPackageUid(name, 0) == service.getApplicationInfo().uid) {
                    throw new IOException("apps");
                }
                config.addAllowedApplication(name);
            }
            config.addRoute("198.18.1.0", 24);
        } else {
            config.addDisallowedApplication(service.getPackageName());
        }
        ParcelFileDescriptor descriptor = config.establish();
        if (descriptor == null) throw new IOException("vpn");
        // This UID is excluded from the VPN, so its default network cannot
        // be the tunnel itself. Keep non-GitHub lookups on that network.
        Fallback resolver = (query, signal, callback) -> {
            Network upstream = cm.getActiveNetwork();
            if (upstream == null) {
                callback.send(null);
                return;
            }
            DnsResolver.getInstance().rawQuery(upstream, query, DnsResolver.FLAG_EMPTY, Runnable::run, signal,
                    new DnsResolver.Callback<byte[]>() {
                        @Override public void onAnswer(byte[] answer, int rcode) { callback.send(answer); }
                        @Override public void onError(DnsResolver.DnsException e) { callback.send(null); }
                    });
        };
        if (!apps) return new DnsBridge(descriptor, resolver, stopped);
        return routed(descriptor, resolver, stopped);
    }

    // Rust duplicates the nonblocking TUN and its half of the datagram pair
    // before returning. No TCP payload passes through the Java heap.
    static DnsBridge routed(ParcelFileDescriptor descriptor, Fallback resolver, Runnable stopped)
            throws IOException, ErrnoException {
        FileDescriptor platform = new FileDescriptor();
        FileDescriptor engine = new FileDescriptor();
        try (descriptor) {
            Os.socketpair(OsConstants.AF_UNIX, OsConstants.SOCK_DGRAM
                    | OsConstants.SOCK_NONBLOCK | OsConstants.SOCK_CLOEXEC, 0, platform, engine);
            try (ParcelFileDescriptor local = ParcelFileDescriptor.dup(engine)) {
                NativeCore.request("app_vpn", "tun", descriptor.getFd(), "dns", local.getFd());
                return new DnsBridge(ParcelFileDescriptor.dup(platform), resolver, stopped, true);
            }
        } finally {
            if (platform.valid()) Os.close(platform);
            if (engine.valid()) Os.close(engine);
        }
    }

    DnsBridge(ParcelFileDescriptor descriptor, Fallback fallback, Runnable stopped) {
        this(descriptor, fallback, stopped, false);
    }

    private DnsBridge(ParcelFileDescriptor descriptor, Fallback fallback, Runnable stopped, boolean apps) {
        this.apps = apps;
        this.tunnel = descriptor;
        this.fallback = fallback;
        this.stopped = stopped;
        probes.allowCoreThreadTimeOut(true);
        new Thread(this::read, "turbo-dns").start();
    }

    private void read() {
        StructPollfd poll = new StructPollfd();
        poll.fd = tunnel.getFileDescriptor();
        poll.events = (short) OsConstants.POLLIN;
        byte[] buffer = new byte[DnsPacket.MTU];
        try {
            while (!closed) {
                int size;
                try {
                    if (Os.poll(new StructPollfd[]{poll}, 500) == 0) continue;
                    if ((poll.revents & OsConstants.POLLIN) == 0 || closed) break;
                    size = Os.read(poll.fd, buffer, 0, buffer.length);
                    if (size <= 0) break;
                } catch (ErrnoException e) {
                    if (e.errno == OsConstants.EAGAIN || e.errno == OsConstants.EINTR) continue;
                    break;
                }
                DnsPacket packet = DnsPacket.parse(buffer, size);
                if (packet == null) continue;
                if (apps) {
                    // Mapping is local and immediate. No probes until a client
                    // actually opens a TCP connection to the mapped address.
                    byte[] selected = NativeCore.resolve(packet.query);
                    if (selected != null) write(packet, selected);
                    else system(packet);
                    continue;
                }
                // Never make unrelated queries queue behind slow TLS checks.
                if (!NativeCore.isTarget(packet.query)) {
                    system(packet);
                    continue;
                }
                try {
                    probes.execute(() -> {
                        if (closed) return;
                        byte[] selected = NativeCore.resolve(packet.query);
                        if (selected != null) write(packet, selected);
                        else system(packet);
                    });
                } catch (RejectedExecutionException full) {
                    system(packet);
                }
            }
        } catch (IOException | RuntimeException ignored) {
            // A revoked VPN can invalidate the descriptor during a read.
        } finally {
            if (!closed) stopped.run();
        }
    }

    private void system(DnsPacket packet) {
        if (closed) return;
        if (queries.size() >= 128) {
            write(packet, null);
            return;
        }
        CancellationSignal signal = new CancellationSignal();
        queries.add(signal);
        if (closed) {
            queries.remove(signal);
            return;
        }
        try {
            fallback.resolve(packet.query, signal, data -> {
                if (queries.remove(signal)) write(packet, data);
            });
        } catch (RuntimeException e) {
            if (queries.remove(signal)) write(packet, null);
        }
    }

    private synchronized void write(DnsPacket packet, byte[] answer) {
        if (closed) return;
        byte[] reply = packet.reply(answer);
        try {
            Os.write(tunnel.getFileDescriptor(), reply, 0, reply.length);
        } catch (ErrnoException | IOException ignored) {
            // On a full tunnel queue the resolver may retry. Never block shutdown.
        }
    }

    @Override public void close() {
        synchronized (this) {
            if (closed) return;
            closed = true;
            try { tunnel.close(); } catch (IOException ignored) {}
        }
        probes.shutdownNow();
        for (CancellationSignal signal : queries) signal.cancel();
        queries.clear();
    }
}
