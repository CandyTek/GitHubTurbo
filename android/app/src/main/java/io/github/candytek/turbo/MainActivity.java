package io.github.candytek.turbo;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.graphics.Insets;
import android.graphics.Typeface;
import android.net.VpnService;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.provider.Settings;
import android.view.Gravity;
import android.view.View;
import android.view.WindowInsets;
import android.view.inputmethod.InputMethodManager;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONObject;

import java.util.ArrayList;
import java.util.List;
import java.util.Set;

import static io.github.candytek.turbo.Ui.*;

public final class MainActivity extends Activity {
    static final int EXPORT = 102;
    private static final int VPN = 101;
    static final String ADDRESS = "http://127.0.0.1:18080";
    private final Handler main = new Handler(Looper.getMainLooper());
    private final ScrollView[] pages = new ScrollView[3];
    private final ImageView[] icons = new ImageView[3];
    private final TextView[] labels = new TextView[3];
    private final TextView[] modes = new TextView[3];
    private LinearLayout address, application;
    private TextView selectedApps, vpnHelp, appAction;
    private int current;
    private long waitUntil;
    private PowerDial dial;
    private TextView badge, duration, speed, connections, bytes, modeNote, proxyTitle;
    private DownloadsPage downloads;
    private SettingsPage settings;
    Ui ui;
    SharedPreferences prefs;

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        ui = new Ui(this);
        prefs = NativeCore.settings(this);
        LinearLayout root = ui.column();
        root.setBackgroundColor(BG);
        root.addView(header(), FULL, ui.dp(60));
        FrameLayout box = new FrameLayout(this);
        root.addView(box, new LinearLayout.LayoutParams(FULL, 0, 1));
        for (int i = 0; i < pages.length; i++) {
            pages[i] = new ScrollView(this);
            box.addView(pages[i], FULL, FULL);
        }
        home(ui.page(pages[0]));
        downloads = new DownloadsPage(this, ui.page(pages[1]));
        settings = new SettingsPage(this, ui.page(pages[2]));
        LinearLayout bar = navigation();
        root.addView(bar, FULL, WRAP);
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
            root.setOnApplyWindowInsetsListener((v, insets) -> {
                Insets system = insets.getInsets(WindowInsets.Type.systemBars()
                        | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
                v.setPadding(system.left, system.top, system.right, system.bottom);
                bar.setVisibility(insets.isVisible(WindowInsets.Type.ime()) ? View.GONE : View.VISIBLE);
                return insets;
            });
        }
        setContentView(root);
        select(saved == null ? 0 : saved.getInt("tab", 0));
        if (saved == null) receive(getIntent());
        else downloads.restore(saved.getString("draft", ""));
    }

    @Override protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putInt("tab", current);
        state.putString("draft", downloads.draft());
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        receive(intent);
    }

    private void receive(Intent intent) {
        if (intent == null || !Intent.ACTION_SEND.equals(intent.getAction())
                || !"text/plain".equals(intent.getType())) return;
        CharSequence data = intent.getCharSequenceExtra(Intent.EXTRA_TEXT);
        if (data == null || data.length() > 16384) return;
        select(1);
        downloads.prefill(data.toString());
        // Keep the launch identity across recreation without retaining a
        // sender's text, ClipData or other extras on the activity.
        setIntent(intent.cloneFilter());
    }

    private LinearLayout header() {
        LinearLayout row = ui.row();
        ui.pad(row, 20, 0);
        row.addView(ui.icon(R.drawable.ic_turbo, 0), ui.dp(31), ui.dp(31));
        ui.gap(row, 8);
        TextView title = ui.text("GitHubTurbo", 21, WHITE, true);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        title.setLetterSpacing(-.025f);
        title.setSingleLine();
        title.setAutoSizeTextTypeUniformWithConfiguration(15, 21, 1, android.util.TypedValue.COMPLEX_UNIT_SP);
        ui.flex(row, title);
        badge = ui.center("", 12, MUTED, true);
        row.addView(badge, WRAP, WRAP);
        return row;
    }

    private LinearLayout navigation() {
        LinearLayout outer = ui.column();
        ui.separator(outer, 0);
        LinearLayout row = ui.row();
        outer.addView(row, FULL, ui.dp(68));
        String[] names = {"加速", "下载", "设置"};
        int[] symbols = {R.drawable.ic_connect, R.drawable.ic_download, R.drawable.ic_settings};
        for (int i = 0; i < names.length; i++) {
            int id = i;
            LinearLayout item = ui.column();
            item.setGravity(Gravity.CENTER);
            item.setMinimumHeight(ui.dp(64));
            item.setOnClickListener(v -> select(id));
            item.setBackground(ui.tap(0, 14));
            item.setFocusable(true);
            icons[i] = ui.icon(symbols[i], DIM);
            item.addView(icons[i], ui.dp(56), ui.dp(30));
            labels[i] = ui.center(names[i], 12, DIM, true);
            ui.add(item, labels[i], 4);
            ui.flex(row, item);
        }
        return outer;
    }

    void select(int tab) {
        hideKeyboard();
        for (int i = 0; i < pages.length; i++) {
            boolean on = i == tab;
            pages[i].setVisibility(on ? View.VISIBLE : View.GONE);
            labels[i].setTextColor(on ? MINT : DIM);
            icons[i].setColorFilter(on ? MINT : DIM);
            icons[i].setBackground(on ? ui.shape(MINT_BG, 14, 0) : null);
            icons[i].setPadding(0, ui.dp(4), 0, ui.dp(4));
            ((View) icons[i].getParent()).setSelected(on);
        }
        current = tab;
        refresh();
    }

    private void home(LinearLayout page) {
        LinearLayout hero = ui.column();
        hero.setGravity(Gravity.CENTER);
        page.addView(hero, new LinearLayout.LayoutParams(FULL, WRAP, 1));
        dial = new PowerDial(this);
        dial.setOnClickListener(v -> power());
        int height = getResources().getConfiguration().screenHeightDp < 735 ? 148 : 212;
        hero.addView(dial, ui.dp(height), ui.dp(height));
        duration = ui.center("00:00:00", 15, MUTED, false);
        duration.setTypeface(Typeface.MONOSPACE);
        duration.setLetterSpacing(.11f);
        ui.add(hero, duration, 0);

        LinearLayout meters = ui.row();
        speed = metric(meters, "当前接收");
        divider(meters);
        bytes = metric(meters, "接收总量");
        divider(meters);
        connections = metric(meters, "当前连接");
        ui.add(page, meters, 11);

        LinearLayout box = ui.panel();
        LinearLayout picker = ui.row();
        picker.setBackground(ui.shape(BG, 14, 0));
        ui.pad(picker, 4, 4);
        String[] choices = {"应用 VPN", "智能 DNS", "本机代理"};
        for (int i = 0; i < choices.length; i++) {
            final int choice = i;
            TextView v = ui.center(choices[i], 14, MUTED, true);
            v.setMinimumHeight(ui.dp(42));
            v.setSingleLine();
            v.setAutoSizeTextTypeUniformWithConfiguration(11, 14, 1, android.util.TypedValue.COMPLEX_UNIT_SP);
            v.setOnClickListener(view -> mode(choice));
            v.setFocusable(true);
            modes[i] = v;
            ui.flex(picker, v);
        }
        box.addView(picker, FULL, WRAP);
        modeNote = ui.note("");
        modeNote.setMinLines(2);
        ui.add(box, modeNote, 12);
        ui.separator(box, 12);
        application = ui.row();
        application.addView(ui.icon(R.drawable.ic_dns, MINT), ui.dp(22), ui.dp(22));
        ui.gap(application, 11);
        LinearLayout info = ui.column();
        info.addView(ui.text("加速范围", 12, MUTED, false));
        selectedApps = ui.text("", 15, WHITE, true);
        selectedApps.setMaxLines(2);
        selectedApps.setEllipsize(android.text.TextUtils.TruncateAt.END);
        ui.add(info, selectedApps, 4);
        ui.flex(application, info);
        ui.gap(application, 8);
        appAction = ui.action("选择应用", false, v -> {
            if (TurboService.state.apps()) openSelected();
            else pickApps(false);
        });
        application.addView(appAction, WRAP, WRAP);
        box.addView(application, FULL, WRAP);
        vpnHelp = ui.center("如何确认 VPN 已生效？", 13, BLUE, true);
        vpnHelp.setBackground(ui.tap(0, 10));
        vpnHelp.setMinimumHeight(ui.dp(40));
        vpnHelp.setOnClickListener(v -> explainVpn());
        vpnHelp.setFocusable(true);
        ui.add(box, vpnHelp, 6);
        address = ui.row();
        LinearLayout left = ui.column();
        proxyTitle = ui.text("本机代理", 12, MUTED, false);
        left.addView(proxyTitle);
        TextView port = ui.text("127.0.0.1:18080", 16, WHITE, true);
        port.setTypeface(Typeface.MONOSPACE);
        ui.add(left, port, 4);
        left.setOnClickListener(v -> copy(ADDRESS));
        ui.flex(address, left);
        ImageView copy = ui.icon(R.drawable.ic_copy, MINT);
        copy.setContentDescription("复制代理地址");
        copy.setBackground(ui.tap(0, 12));
        copy.setOnClickListener(v -> copy(ADDRESS));
        ui.pad(copy, 12, 12);
        address.addView(copy, ui.dp(44), ui.dp(44));
        ui.gap(address, 4);
        address.addView(ui.action("用法", false, v -> guide()), WRAP, WRAP);
        box.addView(address, FULL, WRAP);
        ui.add(page, box, 15);
        // Keep the app picker and help visible with larger fonts and a
        // three-button system bar. Very small windows can still scroll.
        View.OnLayoutChangeListener fit = (view, l, t, r, b, oldL, oldT, oldR, oldB) -> {
            int available = pages[0].getHeight() - page.getPaddingTop() - page.getPaddingBottom()
                    - meters.getHeight() - duration.getHeight() - box.getHeight() - ui.dp(11 + 15);
            if (pages[0].getHeight() == 0 || box.getHeight() == 0) return;
            int size = Math.max(ui.dp(134), Math.min(ui.dp(212), available));
            if (size != dial.getLayoutParams().height) {
                LinearLayout.LayoutParams params = (LinearLayout.LayoutParams) dial.getLayoutParams();
                params.width = params.height = size;
                dial.setLayoutParams(params);
            }
        };
        pages[0].addOnLayoutChangeListener(fit);
        box.addOnLayoutChangeListener(fit);
        renderMode();
    }

    private TextView metric(LinearLayout parent, String name) {
        LinearLayout cell = ui.column();
        TextView value = ui.center("0", 17, WHITE, true);
        value.setSingleLine();
        value.setAutoSizeTextTypeUniformWithConfiguration(11, 17, 1, android.util.TypedValue.COMPLEX_UNIT_SP);
        cell.addView(value, FULL, ui.dp(24));
        ui.add(cell, ui.center(name, 12, MUTED, false), 5);
        ui.flex(parent, cell);
        return value;
    }

    private void divider(LinearLayout row) {
        View bar = new View(this);
        bar.setBackgroundColor(EDGE);
        row.addView(bar, ui.dp(1), ui.dp(30));
    }

    private void mode(int choice) {
        if (Access.mode(prefs) == choice) return;
        if (TurboService.state.connected() || SystemClock.elapsedRealtime() < waitUntil) {
            toast("请先停止加速，再切换接入方式");
            return;
        }
        if (TurboService.state.downloading() && prefs.getBoolean("enhanced", false)) {
            toast("请在当前下载完成后切换增强代理");
            return;
        }
        prefs.edit().putInt(Access.MODE, choice).apply();
        renderMode();
        refresh();
    }

    private void openSelected() {
        List<String> names = new ArrayList<>(Access.selected(this));
        if (names.size() == 1) {
            launchSelected(names.get(0));
            return;
        }
        String[] choices = new String[names.size()];
        for (int i = 0; i < names.size(); i++) {
            String name = names.get(i);
            choices[i] = Access.summary(this, java.util.Collections.singleton(name)) + "\n" + name;
        }
        new AlertDialog.Builder(this).setTitle("打开已选应用").setItems(choices, (d, which) ->
                launchSelected(names.get(which))).setNegativeButton("取消", null).show();
    }

    private void launchSelected(String name) {
        if (!TurboService.state.apps() || !Access.selected(this).contains(name)) return;
        try {
            Intent launch = getPackageManager().getLaunchIntentForPackage(name);
            if (launch != null) {
                startActivity(launch);
                return;
            }
        } catch (RuntimeException ignored) {}
        toast("无法打开应用，请先停止 VPN 并重新选择");
    }

    private void pickApps(boolean connectAfter) {
        if (TurboService.state.connected() || SystemClock.elapsedRealtime() < waitUntil) {
            toast("请先停止加速，再更改应用");
            return;
        }
        new AppPicker(this).show(() -> {
            renderMode();
            if (connectAfter && !Access.selected(this).isEmpty()) power();
        });
    }

    void renderMode() {
        int choice = Access.mode(prefs);
        boolean apps = choice == Access.APPS;
        boolean enhanced = prefs.getBoolean("enhanced", false);
        for (int i = 0; i < modes.length; i++) {
            boolean on = i == choice;
            modes[i].setSelected(on);
            modes[i].setTextColor(on ? MINT : MUTED);
            modes[i].setBackground(ui.tap(on ? MINT_BG : 0, 11));
            ui.pad(modes[i], 3, 4);
        }
        address.setVisibility(apps ? View.GONE : View.VISIBLE);
        application.setVisibility(apps ? View.VISIBLE : View.GONE);
        vpnHelp.setVisibility(apps ? View.VISIBLE : View.GONE);
        if (apps) {
            selectedApps.setText(Access.summary(this, Access.selected(this)));
            vpnNote(TurboService.state);
        } else {
            modeNote.setText(choice == Access.DNS ? "仅通过 VPN 优选 DNS 地址，同时开启本机代理。要转发 App 的连接，请选「应用 VPN」。"
                    : enhanced ? "增强代理已选。仅供单独信任本机证书的客户端使用，请避免传输敏感信息。"
                    : "供 Termux 等客户端手动配置。其他 App 可选「应用 VPN」。");
        }
        proxyTitle.setText(enhanced ? "HTTPS 增强代理" : "HTTP 代理地址");
    }

    private void vpnNote(TurboService.State state) {
        JSONObject core = state.core;
        Ui.update(appAction, state.apps() ? "打开应用" : "选择应用");
        Ui.update(modeNote, state.apps() ? vpnProgress(core)
                : "选好应用后，点上方开关授权本机 VPN。仅转发 GitHub 加密连接，无需安装证书。");
    }

    static String vpnProgress(JSONObject core) {
        if (core.optLong("vpn_received") > 0) {
            long kept = core.optLong("vpn_retained"), stopped = core.optLong("vpn_retired");
            if (kept + stopped > 0) return "本次加速中，达标留用 " + kept + " 次，停止优选 " + stopped + " 次。详情见设置。";
            if (core.optLong("vpn_switched") > 0) return "已尝试其他地址。设置中可查看传输速度是否达标。";
            if (core.optLong("vpn_slow") > 0) return "检测到慢速，后续新连接才可能换址。公开文件可试「下载」。";
            return "已转发 " + core.optLong("vpn_opened") + " 次连接 · 已发送 " + Format.bytes(core.optLong("vpn_sent"))
                    + "。设置里可查看命中与失败次数。";
        }
        if (core.optLong("vpn_failed") > 0) return "已接入，但连接失败。请检查网络，或点击下方说明排查。";
        if (core.optLong("vpn_opened") > 0) return "已连到 GitHub，等待服务器返回数据。";
        if (core.optLong("vpn_dns") > 0) return "已命中 GitHub 域名，等待应用建立新连接。";
        return "等待流量。点「打开应用」后刷新 GitHub 仓库页面。";
    }

    private void explainVpn() {
        new AlertDialog.Builder(this).setTitle("检查应用 VPN")
                .setMessage("1. 选中实际发起请求的应用，点开关并允许系统 VPN。授权后点「打开应用」，刷新一个 GitHub 仓库。外部浏览器或下载器需要另外选中。\n\n"
                        + "2. 回到首页。收到数据后会显示「已转发」。设置中的 VPN 统计只算选中应用，不含内置下载。连接数可能随请求结束变回 0。\n\n"
                        + "3. 如果一直等待，应用可能复用旧连接、缓存地址，或使用自己的加密 DNS。私人 DNS、其他 VPN 或直接连 IP 也可能绕过分流。可等缓存过期后重开 App。\n\n"
                        + "仅支持指定 GitHub 域名的 HTTPS（TCP 443）。不支持 SSH 和仅使用 QUIC 的客户端。VPN 优选线路，不解密内容，也不触发分段、重复 API 请求或网页增强。大文件建议分享公开链接到「下载」。")
                .setPositiveButton("知道了", null).show();
    }

    private void power() {
        if (SystemClock.elapsedRealtime() < waitUntil) return;
        if (TurboService.state.connected()) {
            send(TurboService.DISCONNECT, null);
            return;
        }
        int choice = Access.mode(prefs);
        if (choice == Access.LOCAL) {
            send(TurboService.CONNECT, null);
            return;
        }
        boolean apps = choice == Access.APPS;
        Set<String> selected = Access.selected(this);
        if (apps && selected.isEmpty()) {
            pickApps(true);
            return;
        }
        String message = apps
                ? "范围为「" + Access.summary(this, selected) + "」。将占用系统 VPN，可能替换当前 VPN。\n\n"
                    + "在本机处理所选应用的 DNS，转发指定 GitHub 域名的 TCP 443 连接。其他域名交还原网络解析。GitHub 由本机 Rust 核心选路，原应用自行验证证书。不会解密 HTTPS，也不启用增强代理。"
                : "系统会为本机 DNS 建立 VPN，可能替换当前 VPN。仅路由到虚拟 DNS 的查询。GitHub 域名由 Rust 选路，其余交还原网络解析。\n\n"
                    + "网页和文件本身仍由原应用直连。私人 DNS、应用内加密 DNS 可能绕过此功能。";
        new AlertDialog.Builder(this).setTitle(apps ? "启用应用 VPN" : "启用智能 DNS")
                .setMessage(message).setNegativeButton("取消", null)
                .setPositiveButton("继续", (dialog, which) -> {
                    try {
                        Intent permission = VpnService.prepare(this);
                        if (permission != null) startActivityForResult(permission, VPN);
                        else send(TurboService.CONNECT, null);
                    } catch (RuntimeException unavailable) {
                        toast("无法请求 VPN 授权，请使用本机代理");
                    }
                }).show();
    }

    @Override protected void onActivityResult(int code, int result, Intent data) {
        super.onActivityResult(code, result, data);
        if (code == VPN) {
            if (result == RESULT_OK && Access.mode(prefs) != Access.LOCAL) send(TurboService.CONNECT, null);
            else toast("未授权，VPN 未开启");
        } else if (code == EXPORT && result == RESULT_OK && data != null && data.getData() != null) {
            settings.export(data.getData());
        }
    }

    void notifications() {
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                != PackageManager.PERMISSION_GRANTED && !prefs.getBoolean("askedNotice", false)) {
            prefs.edit().putBoolean("askedNotice", true).apply();
            requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, 103);
            return;
        }
        try {
            startActivity(new Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                    .putExtra(Settings.EXTRA_APP_PACKAGE, getPackageName()));
        } catch (RuntimeException e) { toast("请在系统设置中管理 GitHubTurbo 通知"); }
    }

    void send(String op, String url) {
        try {
            TurboService.command(this, op, url);
            if (op.equals(TurboService.CONNECT) || op.equals(TurboService.DISCONNECT)) {
                waitUntil = SystemClock.elapsedRealtime() + 700;
                refresh();
            }
        } catch (RuntimeException e) {
            toast("无法启动服务，请检查系统的后台运行限制");
        }
    }

    void guide() {
        boolean secure = prefs.getBoolean("enhanced", false);
        String command = "git -c http.https://github.com.proxy=" + ADDRESS
                + (secure ? " -c http.https://github.com.sslCAInfo=\"$HOME/GitHubTurbo-CA.pem\"" : "")
                + " clone https://github.com/OWNER/REPO.git";
        String help = "先在首页开启加速，在 Termux 将 OWNER 和 REPO 替换为仓库所有者和名称。命令仅对本次 Git 操作生效。\n\n"
                + (secure ? "已选增强代理。先在设置中导出本机 CA 公钥证书，将核对过的文件放在 Termux 的 $HOME/GitHubTurbo-CA.pem。代理能读取经过它的请求和响应，请只用于公开仓库。\n\n"
                    : "默认仅转发加密隧道，Git 仍验证 GitHub 的证书。需要 Git 慢速备用连接时，再阅读设置中的增强代理说明。\n\n")
                + command + "\n\n其他应用可为 GitHub 单独配置 HTTP 代理 " + ADDRESS
                + "。只支持 GitHub HTTPS，不支持 SSH 或全局代理。";
        new AlertDialog.Builder(this).setTitle("在 Termux 中克隆").setMessage(help)
                .setPositiveButton("复制命令", (d, w) -> copy(command))
                .setNegativeButton("关闭", null).show();
    }

    void copy(String value) {
        getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText("GitHubTurbo", value));
        if (Build.VERSION.SDK_INT < 33) toast("已复制");
    }

    void toast(String message) {
        Toast.makeText(this, message, Toast.LENGTH_SHORT).show();
    }

    void hideKeyboard() {
        View focused = getCurrentFocus();
        if (focused != null) {
            getSystemService(InputMethodManager.class).hideSoftInputFromWindow(focused.getWindowToken(), 0);
            focused.clearFocus();
        }
    }

    private final Runnable render = this::refresh;

    private void refresh() {
        TurboService.State state = TurboService.state;
        boolean active = state.active();
        boolean waiting = SystemClock.elapsedRealtime() < waitUntil;
        String status = waiting ? "处理中" : state.apps()
                ? state.core.optLong("vpn_received") > 0 ? "已转发" : "VPN 已连接"
                : state.vpn ? "DNS 已连接"
                : state.connected() ? "代理已开启" : state.downloading() ? "下载中" : "待机";
        if (!badge.getText().toString().endsWith(status)) {
            badge.setText(getString(R.string.run_status, status));
            badge.setTextColor(active ? MINT : MUTED);
            badge.setBackground(ui.shape(active ? MINT_BG : PANEL, 14, EDGE));
            ui.pad(badge, 11, 6);
        }
        JSONObject data = state.core;
        if (waiting && !main.hasCallbacks(render)) main.postDelayed(render, 720);
        if (current == 0) {
            dial.state(state.connected(), waiting);
            Ui.update(duration, Format.duration(active ? data.optLong("seconds") : 0));
            Ui.update(speed, getString(R.string.speed, Format.bytes(active ? state.speed : 0)));
            boolean apps = Access.mode(prefs) == Access.APPS;
            if (apps) vpnNote(state);
            Ui.update(bytes, Format.bytes(data.optLong(apps && (state.apps() || !state.downloading()) ? "vpn_received" : "bytes")));
            Ui.update(connections, String.valueOf(state.connected() ? data.optLong(state.apps() ? "vpn_active" : "connections") : 0));
        }
        if (current == 1) downloads.refresh(state);
        if (current == 2) settings.refresh(state);
    }

    @Override protected void onResume() {
        super.onResume();
        TurboService.observe(render);
        refresh();
    }

    @Override protected void onPause() {
        TurboService.detach(render);
        main.removeCallbacks(render);
        super.onPause();
    }
}
