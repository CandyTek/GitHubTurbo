package io.github.candytek.turbo;

import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.SharedPreferences;
import android.graphics.Typeface;
import android.net.Uri;
import android.os.SystemClock;
import android.text.InputFilter;
import android.text.InputType;
import android.view.Gravity;
import android.view.View;
import android.view.inputmethod.EditorInfo;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import org.json.JSONObject;

import java.io.IOException;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

import static io.github.candytek.turbo.Ui.*;

final class DownloadsPage {
    private static final Pattern URL = Pattern.compile("https://[^\\s<>\"，。]+", Pattern.CASE_INSENSITIVE);
    private final MainActivity app;
    private final EditText input;
    private final TextView submit, paste, progressName, progressText, status, lastName, lastSummary;
    private final LinearLayout task, last;
    private final ProgressBar bar;
    private long waiting;

    DownloadsPage(MainActivity app, LinearLayout page) {
        this.app = app;
        Ui ui = app.ui;
        ui.add(page, ui.text("下载文件", 25, WHITE, true), 8);
        ui.add(page, ui.note("粘贴公开仓库地址可下载默认分支 ZIP，也可以从浏览器分享文件链接。无需开启代理或 VPN。"), 8);
        LinearLayout box = ui.panel();
        LinearLayout label = ui.row();
        label.addView(ui.icon(R.drawable.ic_link, MINT), ui.dp(21), ui.dp(21));
        ui.gap(label, 8);
        ui.flex(label, ui.text("GitHub 链接", 15, WHITE, true));
        paste = ui.center("粘贴", 14, MINT, true);
        paste.setMinimumHeight(ui.dp(40));
        paste.setMinimumWidth(ui.dp(56));
        paste.setBackground(ui.tap(0, 10));
        paste.setOnClickListener(v -> {
            ClipData data = app.getSystemService(ClipboardManager.class).getPrimaryClip();
            if (data == null || data.getItemCount() == 0 || data.getItemAt(0).getText() == null) {
                app.toast("剪贴板没有文本链接");
            } else prefill(data.getItemAt(0).getText().toString());
        });
        label.addView(paste);
        box.addView(label, FULL, WRAP);
        input = new EditText(app);
        input.setTextColor(WHITE);
        input.setTextSize(15);
        input.setHintTextColor(DIM);
        input.setHint("https://github.com/owner/repo");
        input.setContentDescription("仓库地址或文件直链");
        input.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI
                | InputType.TYPE_TEXT_FLAG_MULTI_LINE | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        input.setImeOptions(EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING | EditorInfo.IME_ACTION_DONE);
        input.setFilters(new InputFilter[]{new InputFilter.LengthFilter(8192)});
        input.setLines(3);
        input.setGravity(Gravity.TOP | Gravity.START);
        input.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        input.setBackground(ui.shape(BG, 13, EDGE));
        ui.pad(input, 13, 13);
        ui.add(box, input, 5);
        submit = ui.action("开始下载", true, v -> submit());
        ui.add(box, submit, 14);
        status = ui.text("", 13, RED, false);
        status.setVisibility(View.GONE);
        ui.add(box, status, 10);
        ui.add(page, box, 18);

        task = ui.panel();
        progressName = ui.text("", 15, WHITE, true);
        task.addView(progressName, FULL, WRAP);
        bar = new ProgressBar(app, null, android.R.attr.progressBarStyleHorizontal);
        bar.setMax(100);
        ui.add(task, bar, 12);
        progressText = ui.note("");
        ui.add(task, progressText, 8);
        task.setVisibility(View.GONE);
        ui.add(page, task, 14);

        last = ui.panel();
        LinearLayout top = ui.row();
        top.addView(ui.icon(R.drawable.ic_folder, MINT), ui.dp(21), ui.dp(21));
        ui.gap(top, 9);
        ui.flex(top, ui.text("最近保存", 15, WHITE, true));
        top.addView(ui.icon(R.drawable.ic_next, MUTED), ui.dp(17), ui.dp(17));
        last.addView(top, FULL, WRAP);
        lastName = ui.text("", 15, MINT, true);
        lastName.setMaxLines(3);
        ui.add(last, lastName, 12);
        lastSummary = ui.note("");
        ui.add(last, lastSummary, 7);
        last.setOnClickListener(v -> receipt());
        last.setVisibility(View.GONE);
        ui.add(page, last, 14);
        ui.add(page, ui.text("支持的链接", 15, WHITE, true), 21);
        ui.add(page, ui.note("•  公开仓库首页、.git 地址、源码 ZIP 或 tar.gz\n"
                + "•  Release 中具体附件的下载地址、Raw 文件\n"
                + "•  一次一个文件，仅限 HTTPS，暂不支持私有仓库"), 9);
        ui.add(page, ui.text("保存到 Download/GitHubTurbo", 13, BLUE, false), 12);
        ui.add(page, ui.link(R.drawable.ic_settings, "设置大文件与源码加速", MINT, v -> app.select(2)), 8);
    }

    String draft() { return input.getText().toString(); }

    void restore(String text) {
        input.setText(text);
        input.setSelection(input.length());
    }

    void prefill(String text) {
        if (text.length() > 16384) {
            app.toast("链接过长");
            return;
        }
        Matcher match = URL.matcher(text);
        String url = match.find() ? match.group() : text.trim();
        if (url.length() > 8192) {
            app.toast("链接过长");
            return;
        }
        restore(url);
        status.setVisibility(View.GONE);
    }

    private void submit() {
        if (SystemClock.elapsedRealtime() < waiting) return;
        app.hideKeyboard();
        TurboService.State state = TurboService.state;
        if (state.downloading()) {
            new AlertDialog.Builder(app).setTitle("取消当前下载？")
                    .setMessage("已收到的部分会被清除，下次需要重新下载。")
                    .setPositiveButton("取消下载", (d, w) -> app.send(TurboService.CANCEL, null))
                    .setNegativeButton("继续下载", null).show();
            return;
        }
        String url = draft().trim();
        try {
            NativeCore.request("describe", "url", url);
        } catch (IOException e) {
            status.setText(TurboService.explain("url"));
            status.setVisibility(View.VISIBLE);
            return;
        }
        status.setVisibility(View.GONE);
        waiting = SystemClock.elapsedRealtime() + 1000;
        submit.postDelayed(() -> refresh(TurboService.state), 1050);
        app.send(TurboService.FETCH, url);
        refresh(state);
    }

    void refresh(TurboService.State state) {
        boolean busy = state.downloading();
        boolean pending = !busy && SystemClock.elapsedRealtime() < waiting;
        if (busy) waiting = 0;
        input.setEnabled(!busy && !pending);
        paste.setEnabled(input.isEnabled());
        paste.setAlpha(input.isEnabled() ? 1 : .5f);
        Ui.update(submit, busy ? "取消下载" : pending ? "正在准备…" : "开始下载");
        submit.setEnabled(!pending);
        task.setVisibility(busy ? View.VISIBLE : View.GONE);
        if (busy) {
            JSONObject job = state.core.optJSONObject("download");
            long size = job == null ? 0 : job.optLong("length");
            long done = job == null ? 0 : job.optLong("received");
            int percent = Format.percent(done, size);
            bar.setIndeterminate(size <= 0);
            if (size > 0) bar.setProgress(percent, true);
            Ui.update(progressName, state.file);
            String transfer = size > 0 ? percent + "%   ·   " + Format.bytes(done) + " / " + Format.bytes(size)
                    : done > 0 ? "已接收 " + Format.bytes(done) : "正在连接 GitHub";
            long ms = job == null ? 0 : job.optLong("ms");
            Ui.update(progressText, app.getString(R.string.file_progress, transfer, Format.duration(ms / 1000),
                    Format.bytes(ms == 0 ? 0 : (long) (done * 1000.0 / ms))));
        }
        if (!busy && !pending && !state.error.isEmpty() && status.getVisibility() != View.VISIBLE) {
            status.setText(state.error);
            status.setVisibility(View.VISIBLE);
        }
        SharedPreferences prefs = app.prefs;
        String filename = prefs.getString("lastName", "");
        last.setVisibility(filename.isEmpty() ? View.GONE : View.VISIBLE);
        if (!filename.isEmpty()) {
            Ui.update(lastName, filename);
            double elapsed = prefs.getLong("lastMs", 0) / 1000.0;
            Ui.update(lastSummary, app.getString(R.string.recent_file,
                    Format.bytes(prefs.getLong("lastSize", 0)), elapsed));
        }
    }

    private void receipt() {
        SharedPreferences prefs = app.prefs;
        String hash = prefs.getString("lastHash", "");
        String file = prefs.getString("lastName", "");
        Uri uri = Uri.parse(prefs.getString("lastUri", ""));
        TextView message = app.ui.text("Download/GitHubTurbo/" + file
                + "\n\n首字节用时 " + prefs.getLong("firstMs", 0) + " 毫秒"
                + "\n\nSHA-256\n" + hash + "\n\n可与发布者公布的摘要比对。", 14, WHITE, false);
        message.setTextIsSelectable(true);
        message.setTypeface(Typeface.MONOSPACE);
        app.ui.pad(message, 24, 14);
        new AlertDialog.Builder(app).setTitle("下载记录").setView(message)
            .setPositiveButton("打开文件", (d, w) -> {
                try {
                    Intent open = new Intent(Intent.ACTION_VIEW).setDataAndType(uri, app.getContentResolver().getType(uri))
                            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                    app.startActivity(Intent.createChooser(open, "打开文件"));
                } catch (RuntimeException e) { app.toast("文件已移动或没有可用的打开方式"); }
            }).setNegativeButton("复制摘要", (d, w) -> app.copy(hash))
            .setNeutralButton("清除记录", (d, w) -> {
                prefs.edit().remove("lastUri").remove("lastHash").remove("lastSize")
                        .remove("lastMs").remove("firstMs").remove("lastName").apply();
                refresh(TurboService.state);
                app.toast("已清除记录，文件仍保存在下载目录");
            }).show();
    }
}
