package io.github.candytek.turbo;

import android.app.AlertDialog;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;

import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;

import static io.github.candytek.turbo.Ui.*;

final class SettingsPage {
    private static final String CA_WARNING = "仅适用于主动配置此 HTTP 代理并单独信任本机 CA 的客户端。"
            + "代理会在本机解密 HTTPS，再验证 GitHub 的证书并转发。经过它的请求、登录 Cookie 和令牌都可能被本机代理读取。"
            + "建议只用于公开内容。此选项不影响「应用 VPN」，也不能让 GitHub 官方客户端信任本机 CA。\n\n开启后需要先选择「本机代理」并启动一次，再导出 CA 公钥证书。未单独信任它的客户端会报告证书错误。"
            + "不要把本机 CA 设为系统根证书，也不要关闭 Git 的证书验证。证书私钥保存在应用私有目录，卸载后需要重新配置。";
    private static final String VPN_BULK = "\n\n应用 VPN 只观察相应文件域名的加密流量。连续接收至少 4 秒、累计至少 128 KiB 且均速低于 512 KiB/s 时，记下慢地址。极慢的连接会继续积累样本。间隔超过 1 秒则重新计时。"
            + "\n\n每个域名 3 分钟内只做一轮尝试。后台最多用 4 秒验证另外两个候选地址，会增加 DNS 查询和 TLS 握手。下次连接有候选就优先试一次，没准备好就直接照常连接。"
            + "\n\n换址后连续收到至少 2 MiB、均速达到 512 KiB/s 才会在本轮内留用。建连失败、备用胜出或传输变慢就停止优选，后续恢复正常选路。设置中可看「达标留用」和「停止优选」次数。"
            + "\n\n不影响内置下载的线路缓存，不打断当前传输，不重复文件请求。若应用复用旧连接则不会切换。";
    private static final String PRIVACY = "内置下载只处理公开 HTTPS 链接，不携带浏览器登录信息。下载后仅保留最近一次的文件名、文件位置、大小、耗时和摘要，可在下载记录中清除。\n\n"
            + "应用 VPN 仅为勾选的应用处理系统 DNS，并在本机转发指定 GitHub 域名的 TCP 443 加密数据。按系统 UID 分流，共享 UID 的应用可能一起接入。其他网站沿用原线路。列表只在本机选择时读取，保存已选包名。不会记录请求内容。\n\n"
            + "应用 VPN 不监听本机代理端口。使用「本机代理」或「智能 DNS」时，手机上的其他应用也能连接 127.0.0.1:18080。默认透传 TLS。增强代理仅对显式连接此端口的客户端生效。\n\n"
            + "应用 VPN 通常先用原网络解析 GitHub。备用或预验证线路以及内置下载可使用内置地址和 Cloudflare、Google、阿里、腾讯公共加密 DNS 查询目标域名。"
            + "智能 DNS 通过系统 VPN 仅接收虚拟 DNS 地址上的请求。非目标域名交给原网络的解析器，不交给上述选路服务。"
            + "不会自动设置系统代理或安装证书。\n\n"
            + "Android 版不主动预热站点，不拉取第三方 hosts，不通过 GitHub REST API 查找附件。"
            + "打开额外优化仍会增加 GitHub 普通请求与流量。请先单独开启需要的选项。";
    private final MainActivity app;
    private final Ui ui;
    private final TextView stats, vpnStats;
    private final Switch enhanced;

    SettingsPage(MainActivity app, LinearLayout page) {
        this.app = app;
        ui = app.ui;
        ui.add(page, ui.text("加速设置", 25, WHITE, true), 8);
        ui.add(page, ui.note("只开启遇到慢速的项目。额外连接会消耗流量，建议先用 Wi-Fi 测试。点击每项说明查看细节。"), 8);
        section(page, "应用 VPN");
        LinearLayout vpn = ui.panel();
        Switch verify = toggle(vpn, "预先验证线路", "能连上却经常握手失败时开启。首次访问可能变慢。",
                "仅影响应用 VPN 的新连接。默认先用原网络或已验证的缓存线路，约 160 毫秒未连上或失败时，才尝试另一条路径。仅一条连接会转发应用数据。\n\n"
                + "打开后优先使用加密 DNS 与内置候选地址，Rust 先通过 TLS 握手验证目标域名再让应用连接。缓存有效时可复用选路结果。额外探测会增加握手、流量与耗时，不会请求 GitHub API。\n\n"
                + "两种方式都保留客户端自己的 HTTPS 校验。无需导入证书，不会让增强代理读取 VPN 流量。");
        verify.setChecked(app.prefs.getBoolean("vpn_verified", false));
        verify.setOnCheckedChangeListener((v, on) -> {
            app.prefs.edit().putBoolean("vpn_verified", on).apply();
            if (TurboService.state.active()) app.send(TurboService.SETTINGS, null);
        });
        ui.separator(vpn, 12);
        vpnStats = ui.text("", 14, WHITE, false);
        vpn.addView(vpnStats, FULL, WRAP);
        ui.add(vpn, ui.note("只统计应用 VPN。接收与发送量含 TLS 握手和协议开销。"), 9);
        ui.add(page, vpn, 9);

        section(page, "文件下载");
        LinearLayout files = ui.panel();
        option(files, 0, "Release 大文件", "内置下载提前分段，应用 VPN 在下次连接时避开慢地址。",
                "用于内置下载和增强代理。默认已经有慢速救援，本项把提前介入的门槛提高到约 600 毫秒内低于 4 MiB/s。\n\n"
                + "仅处理官方附件域名上有明确长度、强 ETag、未额外压缩且至少 4 MiB 的文件。先增加最多 4 条分段连接。内置下载若还剩 8 MiB 以上，3 秒后整体仍低于 512 KiB/s 且有未分配区间，最多可增至 8 条。核对范围和版本后按顺序写入。"
                + "若额外流量增加而耗时没有改善，可关闭。较小或已够快的文件无需开启。" + VPN_BULK);
        ui.separator(files, 12);
        option(files, 1, "源码 ZIP 与 tar.gz", "内置下载首包慢时尝试备用，应用 VPN 记住慢地址。",
                "用于内置下载和增强代理。处理 codeload 的普通完整归档。约 900 毫秒仍慢时，最多同时比较两路实际数据，已完成或稳定传输会跳过。\n\n"
                + "若早期中断，只在能复现全部已发送前缀时才允许接手，最多核对前 8 MiB。分支变化、动态压缩不同都可能阻止切换。"
                + "比较可能短暂延迟首屏进度，并重复消耗部分流量。" + VPN_BULK);
        ui.add(page, files, 9);

        section(page, "客户端代理");
        LinearLayout clients = ui.panel();
        enhanced = toggle(clients, "增强代理", "可选。解密显式代理中的 HTTPS，仅供单独信任本机 CA 的客户端使用。", CA_WARNING);
        enhanced.setChecked(app.prefs.getBoolean("enhanced", false));
        enhanced.setOnClickListener(v -> {
            boolean before = app.prefs.getBoolean("enhanced", false);
            enhanced.setChecked(before);
            if (TurboService.state.active()) {
                app.toast("请先关闭加速并等待下载结束");
            } else if (before) changeEnhanced(false);
            else new AlertDialog.Builder(app).setTitle("确认启用增强代理？")
                    .setMessage(CA_WARNING).setNegativeButton("取消", null)
                    .setPositiveButton("了解并开启", (d, w) -> changeEnhanced(true)).show();
        });
        ui.separator(clients, 12);
        option(clients, 2, "Git 克隆慢速切换", "需增强代理。只处理匿名 HTTPS 克隆或拉取。",
                "适用于使用本机 CA 的 Git 客户端，作用于公开仓库的 git-upload-pack 取对象请求。"
                + "约 850 毫秒仍慢时，可建立备用连接比较。早期严重停顿时，在逐字节核对全部前缀后才会切换。\n\n"
                + "不改变克隆深度，不主动复制 push、SSH、授权头或带 Cookie 的请求。重新打包后字节可能不同，仍有需要客户端重试的情况。");
        ui.separator(clients, 12);
        option(clients, 3, "提交信息与 Release 列表", "需增强代理。针对网页打开后迟迟不消失的占位条。",
                "仅对已配置增强代理并信任本机 CA 的网页客户端有效。文件提交信息、最新提交和 Release 附件列表等请求等待约 650 毫秒仍慢时，最多再读一次。\n\n"
                + "普通网页、脚本、头像、带认证或条件头的请求会跳过。浏览器渲染或服务端计算造成的等待可能仍然存在。"
                + "应用 VPN 和智能 DNS 都无法读取网页请求，不触发此项。");
        ui.add(page, clients, 9);
        ui.add(page, ui.link(R.drawable.ic_shield, "导出本机 CA 公钥证书", BLUE, v -> pickExport()), 6);
        ui.add(page, ui.link(R.drawable.ic_terminal, "Termux 克隆用法", MINT, v -> app.guide()), 0);

        section(page, "本机代理与内置下载统计");
        LinearLayout metrics = ui.panel();
        stats = ui.text("", 14, WHITE, false);
        metrics.addView(stats, FULL, WRAP);
        ui.add(metrics, ui.note("统计本次或最近一次运行，下次启动核心时清零。"), 10);
        ui.add(page, metrics, 9);
        section(page, "关于与权限");
        LinearLayout info = ui.panel();
        info.addView(ui.link(R.drawable.ic_settings, "前台服务通知", MINT, v -> app.notifications()));
        info.addView(ui.link(R.drawable.ic_shield, "网络与隐私说明", MINT, v -> explain("网络与隐私", PRIVACY)));
        info.addView(ui.link(R.drawable.ic_info, "开源许可", MINT, v -> licenses()));
        ui.add(page, info, 9);
        String version = "";
        try { version = app.getPackageManager().getPackageInfo(app.getPackageName(), 0).versionName; }
        catch (PackageManager.NameNotFoundException ignored) {}
        ui.add(page, ui.center("GitHubTurbo  " + version + "   ·   Rust", 12, DIM, false), 18);
    }

    private void section(LinearLayout page, String name) {
        ui.add(page, ui.text(name, 14, MINT, true), 21);
    }

    private Switch toggle(LinearLayout section, String title, String note, String explanation) {
        LinearLayout row = ui.row();
        LinearLayout description = ui.column();
        description.addView(ui.text(title, 16, WHITE, true));
        ui.add(description, ui.note(note), 6);
        description.setBackground(ui.tap(0, 10));
        description.setOnClickListener(v -> explain(title, explanation));
        description.setFocusable(true);
        ui.flex(row, description);
        ui.gap(row, 10);
        Switch control = new Switch(app);
        control.setContentDescription(title);
        control.setMinHeight(ui.dp(48));
        control.setMinWidth(ui.dp(48));
        row.addView(control);
        section.addView(row, FULL, WRAP);
        return control;
    }

    private void option(LinearLayout section, int index, String title, String note, String details) {
        String key = NativeCore.OPTIONS[index];
        Switch button = toggle(section, title, note, details);
        button.setChecked(app.prefs.getBoolean(key, false));
        button.setOnCheckedChangeListener((v, on) -> {
            app.prefs.edit().putBoolean(key, on).apply();
            if (TurboService.state.active()) app.send(TurboService.SETTINGS, null);
            if (on && index >= 2 && !enhancedEnabled()) app.toast("已保存，启用增强代理后才会生效");
        });
    }

    private boolean enhancedEnabled() { return app.prefs.getBoolean("enhanced", false); }

    private void changeEnhanced(boolean on) {
        if (TurboService.state.active()) {
            app.toast("请先关闭加速并等待下载结束");
            return;
        }
        app.prefs.edit().putBoolean("enhanced", on).apply();
        enhanced.setChecked(on);
        app.renderMode();
        if (on && Access.mode(app.prefs) == Access.APPS) app.toast("仅在本机代理或智能 DNS 模式下启用，应用 VPN 不解密");
    }

    private void explain(String title, String message) {
        new AlertDialog.Builder(app).setTitle(title).setMessage(message).setPositiveButton("知道了", null).show();
    }

    private void pickExport() {
        if (!enhancedEnabled() || !NativeCore.certificate(app).isFile()) {
            explain("尚未生成证书", "如需增强代理，请先阅读并开启该选项，然后在首页启动一次代理。请在首页选择「本机代理」。应用 VPN、内置下载、智能 DNS 和普通代理都不需要证书。");
            return;
        }
        Intent create = new Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
                .setType("application/x-pem-file").putExtra(Intent.EXTRA_TITLE, "GitHubTurbo-CA.pem");
        try { app.startActivityForResult(create, MainActivity.EXPORT); }
        catch (RuntimeException e) { app.toast("未找到系统文件选择器"); }
    }

    void export(Uri destination) {
        if (!"content".equals(destination.getScheme()) || !enhancedEnabled()) return;
        new Thread(() -> {
            File cert = NativeCore.certificate(app);
            try (OutputStream out = app.getContentResolver().openOutputStream(destination, "wt")) {
                if (out == null) throw new IOException();
                Files.copy(cert.toPath(), out);
            } catch (IOException | RuntimeException e) {
                app.runOnUiThread(() -> app.toast("无法导出证书，请选择其他目录"));
                return;
            }
            app.runOnUiThread(() -> app.toast("已导出公钥证书，请仅在指定客户端使用"));
        }, "turbo-export").start();
    }

    private void licenses() {
        new Thread(() -> {
            try (InputStream in = app.getAssets().open("licenses.txt")) {
                ByteArrayOutputStream text = new ByteArrayOutputStream();
                byte[] buffer = new byte[16384];
                int count;
                while ((count = in.read(buffer)) > 0) text.write(buffer, 0, count);
                String[] parts = new String(text.toByteArray(), StandardCharsets.UTF_8)
                        .split("\\r?\\n\\r?\\n────────────────────\\r?\\n\\r?\\n");
                String[] titles = new String[parts.length];
                for (int i = 0; i < titles.length; i++) titles[i] = parts[i].split("\\r?\\n", 2)[0];
                app.runOnUiThread(() -> {
                    if (app.isFinishing() || app.isDestroyed()) return;
                    new AlertDialog.Builder(app).setTitle("开源许可").setItems(titles, (d, which) -> {
                        TextView body = ui.text(parts[which], 13, WHITE, false);
                        body.setTextIsSelectable(true);
                        ui.pad(body, 18, 14);
                        ScrollView scroll = new ScrollView(app);
                        scroll.addView(body);
                        new AlertDialog.Builder(app).setView(scroll).setPositiveButton("关闭", null).show();
                    }).setNegativeButton("关闭", null).show();
                });
            } catch (IOException e) { app.runOnUiThread(() -> app.toast("无法读取许可文件")); }
        }, "turbo-notices").start();
    }

    void refresh(TurboService.State state) {
        JSONObject core = state.core;
        String time = core.optLong("vpn_opened") > 0 ? core.optLong("vpn_connect_ms") + " ms" : "—";
        Ui.update(vpnStats, app.getString(R.string.vpn_statistics, core.optLong("vpn_dns"),
                core.optLong("vpn_opened"), Format.bytes(core.optLong("vpn_received")),
                Format.bytes(core.optLong("vpn_sent")), core.optLong("vpn_extra"), core.optLong("vpn_won"),
                time, core.optLong("vpn_failed"), core.optLong("vpn_slow"), core.optLong("vpn_switched"),
                core.optLong("vpn_retained"), core.optLong("vpn_retired")));
        JSONObject rescue = core.optJSONObject("rescue");
        long requests = 0, wins = 0;
        for (String group : new String[]{"git", "archive", "metadata"}) {
            JSONObject data = core.optJSONObject(group);
            if (data == null) continue;
            requests += data.optLong("extra_requests");
            wins += data.optLong("kept_other") + data.optLong("late_wins");
        }
        Ui.update(stats, app.getString(R.string.statistics, core.optLong("routes"), core.optLong("dns"),
                core.optLong("accepted"), core.optLong("failures"),
                rescue == null ? 0 : rescue.optLong("range_requests"),
                Format.bytes(rescue == null ? 0 : rescue.optLong("range_bytes")), requests, wins,
                core.optLong("tls_reused"), rescue == null ? 0 : rescue.optLong("extra_workers")));
    }
}
