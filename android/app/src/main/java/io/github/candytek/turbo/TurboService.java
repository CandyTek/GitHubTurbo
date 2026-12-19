package io.github.candytek.turbo;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.VpnService;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.widget.Toast;

import org.json.JSONObject;

import java.io.IOException;
import java.util.concurrent.CopyOnWriteArraySet;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.ScheduledThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

/** One serialized owner for Rust, the optional tunnel and the pending download. */
public final class TurboService extends VpnService {
    static final String CONNECT = "connect", DISCONNECT = "disconnect", FETCH = "fetch",
            CANCEL = "cancel", SETTINGS = "settings", STOP = "stop";
    private static final String CHANNEL = "turbo_activity";
    private static final int NOTICE = 80;
    // Serializing across instance boundaries also orders a fast stop/restart.
    private static final ScheduledThreadPoolExecutor WORK = new ScheduledThreadPoolExecutor(1);
    private final Handler main = new Handler(Looper.getMainLooper());
    private ScheduledFuture<?> ticks;
    private DnsBridge tunnel;
    private long generation;
    private boolean appsMode;
    private DownloadFile download;
    private boolean engine;
    private long lastTick, lastBytes, lastNotice, rate, lastAccepted;
    private volatile boolean destroyed;
    private volatile int lastId;
    private Network observed;
    private ConnectivityManager connectivity;

    static final class State {
        final JSONObject core;
        final boolean vpn;
        final String file;
        final long speed;
        final String error;
        State(JSONObject core, boolean vpn, String file, long speed, String error) {
            this.core = core;
            this.vpn = vpn;
            this.file = file;
            this.speed = speed;
            this.error = error;
        }
        boolean apps() { return core.optBoolean("app_vpn"); }
        boolean connected() { return apps() || core.optBoolean("proxy"); }
        boolean downloading() { return file != null; }
        boolean active() { return connected() || downloading(); }
    }
    static volatile State state = new State(new JSONObject(), false, null, 0, "");

    // Service updates already contain a complete snapshot. A screen in
    // standby needs no timer or frame invalidations of its own.
    private static final CopyOnWriteArraySet<Runnable> VIEWS = new CopyOnWriteArraySet<>();

    static void observe(Runnable refresh) { VIEWS.add(refresh); }
    static void detach(Runnable refresh) { VIEWS.remove(refresh); }

    private void publish(State next) {
        state = next;
        if (!VIEWS.isEmpty()) main.post(() -> VIEWS.forEach(Runnable::run));
    }

    static void command(Context context, String op, String url) {
        Intent intent = new Intent(context, TurboService.class).setAction(op);
        if (url != null) intent.putExtra("url", url);
        if (CONNECT.equals(op) || FETCH.equals(op)) context.startForegroundService(intent);
        else context.startService(intent);
    }

    private final ConnectivityManager.NetworkCallback changes = new ConnectivityManager.NetworkCallback() {
        @Override public void onAvailable(Network network) {
            if (observed != null && !network.equals(observed)) invalidateRoutes();
            observed = network;
        }
        @Override public void onLost(Network network) {
            if (network.equals(observed)) {
                observed = null;
                invalidateRoutes();
            }
        }
    };

    private void invalidateRoutes() {
        WORK.execute(() -> {
            if (!destroyed && engine) {
                try { NativeCore.request("network"); } catch (IOException ignored) {}
            }
        });
    }

    @Override public void onCreate() {
        super.onCreate();
        getSystemService(NotificationManager.class).createNotificationChannel(
                new NotificationChannel(CHANNEL, "加速与文件传输", NotificationManager.IMPORTANCE_LOW));
        connectivity = getSystemService(ConnectivityManager.class);
        connectivity.registerDefaultNetworkCallback(changes);
        WORK.execute(() -> DownloadFile.recover(this));
    }

    @Override public int onStartCommand(Intent intent, int flags, int id) {
        lastId = id;
        String op = intent == null || intent.getAction() == null ? STOP : intent.getAction();
        String url = intent == null ? null : intent.getStringExtra("url");
        if (CONNECT.equals(op) || FETCH.equals(op)) {
            try {
                foreground(state, CONNECT.equals(op), FETCH.equals(op));
            } catch (RuntimeException denied) {
                WORK.execute(() -> {
                    show("系统暂时不允许启动前台服务，请在应用内重试");
                    if (!state.active()) stopIfIdle(id);
                });
                return START_NOT_STICKY;
            }
        }
        WORK.execute(() -> execute(op, url, id));
        return START_NOT_STICKY;
    }

    private void execute(String op, String url, int id) {
        if (destroyed) return;
        String error = "";
        try {
            if (CONNECT.equals(op) || FETCH.equals(op)) {
                if (!engine) {
                    NativeCore.configure(this, "start");
                    engine = true;
                }
            }
            switch (op) {
                case CONNECT:
                    if (tunnel != null) break;
                    int mode = Access.mode(NativeCore.settings(this));
                    appsMode = mode == Access.APPS;
                    if (!appsMode) NativeCore.request("proxy");
                    if (mode != Access.LOCAL) {
                        try {
                            long token = ++generation;
                            tunnel = DnsBridge.start(this, appsMode, Access.selected(this),
                                    () -> WORK.execute(() -> {
                                        if (generation == token) revokeDns();
                                    }));
                        } catch (Exception denied) {
                            NativeCore.request("disconnect");
                            appsMode = false;
                            if (denied instanceof PackageManager.NameNotFoundException
                                    || "apps".equals(denied.getMessage())) throw new IOException("apps");
                            throw new IOException("vpn");
                        }
                    }
                    break;
                case DISCONNECT:
                    closeDns();
                    if (engine) NativeCore.request("disconnect");
                    break;
                case FETCH:
                    if (download != null) throw new IOException("busy");
                    download = DownloadFile.start(this, url);
                    break;
                case SETTINGS:
                    if (engine) NativeCore.configure(this, "settings");
                    break;
                case CANCEL:
                    discard();
                    break;
                default:
                    shutdown();
                    break;
            }
        } catch (IOException | RuntimeException e) {
            String message = explain(e.getMessage());
            show(message);
            if (FETCH.equals(op)) error = message;
        }
        update(id, error, true);
    }

    private void update(int id, String error, boolean force) {
        if (destroyed) return;
        JSONObject core = new JSONObject();
        try {
            if (engine) core = NativeCore.request("status");
            JSONObject result = core.optJSONObject("download");
            if (download != null && result != null && !"active".equals(result.optString("phase"))) {
                core = NativeCore.request("cancel");
                if ("done".equals(result.optString("phase"))) {
                    download.publish(result);
                    show("已保存到 Download/GitHubTurbo");
                } else {
                    download.discard();
                    error = explain(result.optString("detail"));
                    show(error);
                }
                download = null;
                force = true;
            }
            if (tunnel != null && !core.optBoolean(appsMode ? "app_vpn" : "proxy")) {
                closeDns();
                NativeCore.request("disconnect");
                show("VPN 已退出，请重新开启加速");
            }
        } catch (IOException | RuntimeException e) {
            discard();
            error = explain(e.getMessage());
            show(error);
            force = true;
        }
        long now = SystemClock.elapsedRealtime();
        if (!core.optBoolean("app_vpn") && !core.optBoolean("proxy") && download == null
                && state.apps()) {
            try {
                for (String name : new String[]{"vpn_dns", "vpn_received", "vpn_sent", "vpn_failed", "vpn_opened",
                        "vpn_extra", "vpn_won", "vpn_connect_ms", "vpn_slow", "vpn_switched",
                        "vpn_retained", "vpn_retired"}) {
                    core.put(name, state.core.optLong(name));
                }
            } catch (org.json.JSONException ignored) {}
        }
        long bytes = core.optLong(appsMode ? "vpn_received" : "bytes");
        if (lastTick == 0 || bytes < lastBytes || now - lastTick >= 400) {
            rate = lastTick == 0 || bytes < lastBytes ? 0 : (bytes - lastBytes) * 1000 / (now - lastTick);
            lastBytes = bytes;
            lastTick = now;
        }
        State current = new State(core, tunnel != null, download == null ? null : download.name, rate, error);
        publish(current);
        if (!current.active()) {
            shutdown();
            stopIfIdle(id);
            return;
        }
        if (ticks != null) ticks.cancel(false);
        int interval = current.downloading() ? 650 : VIEWS.isEmpty() ? 4000 : 1000;
        ticks = WORK.schedule(() -> {
            ticks = null;
            update(lastId, state.error, false);
        }, interval, TimeUnit.MILLISECONDS);
        long accepted = core.optLong(appsMode ? "vpn_opened" : "accepted");
        if (force || ((current.downloading() || accepted != lastAccepted) && now - lastNotice >= 2500)) {
            lastNotice = now;
            lastAccepted = accepted;
            main.post(() -> {
                if (!destroyed && state == current) {
                    try { foreground(current, false, false); }
                    catch (RuntimeException denied) { WORK.execute(() -> execute(STOP, null, lastId)); }
                }
            });
        }
    }

    private void stopIfIdle(int id) {
        main.post(() -> {
            if (!destroyed && id == lastId && !state.active()) {
                stopForeground(STOP_FOREGROUND_REMOVE);
                stopSelfResult(id);
            }
        });
    }

    private void foreground(State current, boolean startingProxy, boolean startingFile) {
        boolean proxy = current.connected() || startingProxy;
        boolean transfer = current.downloading() || startingFile;
        int immutable = PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT;
        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), immutable);
        PendingIntent stop = PendingIntent.getService(this, 1,
                new Intent(this, TurboService.class).setAction(STOP), immutable);
        boolean apps = current.apps() || startingProxy && Access.mode(NativeCore.settings(this)) == Access.APPS;
        String title = !proxy ? "GitHubTurbo" : apps ? "应用 VPN · 加密转发"
                : current.vpn ? "智能 DNS 与本机代理" : "本机代理 · 127.0.0.1:18080";
        Notification.Builder notice = new Notification.Builder(this, CHANNEL).setSmallIcon(R.drawable.ic_status)
                .setContentTitle(title).setContentIntent(open).setOngoing(true).setOnlyAlertOnce(true)
                .setShowWhen(false).setCategory(Notification.CATEGORY_SERVICE)
                .setVisibility(Notification.VISIBILITY_PRIVATE)
                .addAction(new Notification.Action.Builder(null, "全部停止", stop).build());
        if (transfer) {
            JSONObject job = current.core.optJSONObject("download");
            long size = job == null ? 0 : job.optLong("length");
            long done = job == null ? 0 : job.optLong("received");
            notice.setContentText(current.file == null ? "正在准备下载" : "正在下载 " + current.file)
                    .setProgress(100, Format.percent(done, size), size == 0);
        } else if (apps) {
            notice.setContentText(current.core.optLong("vpn_opened") == 0 ? "等待所选应用访问 GitHub"
                    : "已转发 " + current.core.optLong("vpn_opened") + " 次 GitHub 连接");
        } else {
            notice.setContentText("已接入 " + current.core.optLong("accepted") + " 次连接");
        }
        if (Build.VERSION.SDK_INT >= 34) {
            int types = (proxy ? ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE : 0)
                    | (transfer ? ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC : 0);
            startForeground(NOTICE, notice.build(), types);
        } else {
            startForeground(NOTICE, notice.build());
        }
    }

    private void discard() {
        if (download == null) return;
        try { NativeCore.request("cancel"); } catch (IOException ignored) {}
        download.discard();
        download = null;
    }

    private void closeDns() {
        appsMode = false;
        generation++;
        if (tunnel != null) {
            tunnel.close();
            tunnel = null;
        }
    }

    private void shutdown() {
        if (ticks != null) {
            ticks.cancel(false);
            ticks = null;
        }
        closeDns();
        discard();
        if (engine) {
            try { NativeCore.request("shutdown"); } catch (IOException ignored) {}
            engine = false;
        }
        rate = lastBytes = lastTick = lastNotice = 0;
    }

    private void revokeDns() {
        if (destroyed || tunnel == null) return;
        show(appsMode ? "应用 VPN 已断开" : "智能 DNS 已断开");
        execute(DISCONNECT, null, lastId);
    }

    @Override public void onRevoke() {
        WORK.execute(this::revokeDns);
    }

    @Override public void onTimeout(int startId, int fgsType) {
        show("系统前台传输时间已用完，任务已停止");
        stopForeground(STOP_FOREGROUND_REMOVE);
        stopSelf();
    }

    @Override public void onDestroy() {
        destroyed = true;
        connectivity.unregisterNetworkCallback(changes);
        WORK.execute(() -> {
            shutdown();
            if (state.active()) publish(new State(new JSONObject(), false, null, 0, ""));
        });
        super.onDestroy();
    }

    private void show(String message) {
        main.post(() -> Toast.makeText(getApplicationContext(), message, Toast.LENGTH_SHORT).show());
    }

    static String explain(String reason) {
        if (reason != null && reason.matches("HTTP [0-9]{3}")) {
            if (reason.equals("HTTP 404")) return "找不到公开文件，请检查仓库、分支或附件地址";
            if (reason.equals("HTTP 403") || reason.equals("HTTP 429")) return reason + " · 访问受限，请稍后再试";
            return reason + " · 未取得完整文件，请检查链接";
        }
        return switch (reason == null ? "" : reason) {
            case "url" -> "请填写公开的 GitHub 仓库、源码压缩包或 Release 文件链接";
            case "port" -> "本机 18080 端口被占用，请先停止其他代理";
            case "vpn" -> "VPN 连接失败，请检查系统授权和其他 VPN 的状态";
            case "apps" -> "请选择当前已安装的应用，移除已卸载的项目后重试";
            case "init" -> "Rust 核心初始化失败，请检查设备存储或关闭增强代理";
            case "busy" -> "已有下载任务，请等待完成或取消";
            case "timeout" -> "等待响应超时，请稍后重试";
            case "network", "interrupted" -> "传输中断，请检查网络和链接后重试";
            case "representation" -> "收到网页、分段或额外编码的响应，请改用公开文件的直接下载链接";
            case "length" -> "文件不完整，未保存，请重新下载";
            case "state", "offline" -> "加速核心已退出，请重新启动";
            default -> "无法保存文件，请检查下载目录与可用空间";
        };
    }
}
