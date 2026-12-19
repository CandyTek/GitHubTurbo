package io.github.candytek.turbo;

import android.app.AlertDialog;
import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.view.inputmethod.InputMethodManager;
import android.widget.BaseAdapter;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.TextView;

import java.text.Collator;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;

import static io.github.candytek.turbo.Ui.*;

/** Only launcher-visible applications, queried locally when the picker opens.
 * A search or a cancelled dialog never alters the active selection. */
final class AppPicker extends BaseAdapter {
    private final MainActivity app;
    private final Ui ui;
    private final Set<String> selected;
    private final List<Entry> visible = new ArrayList<>();
    private List<Entry> all = new ArrayList<>();
    private TextView count, empty;

    private static final class Entry {
        final String name, label, search;
        final boolean available;
        Entry(String name, String label, boolean available) {
            this.name = name;
            this.label = label;
            this.available = available;
            search = (name + " " + label).toLowerCase(Locale.ROOT);
        }
    }

    AppPicker(MainActivity app) {
        this.app = app;
        ui = app.ui;
        selected = new HashSet<>(Access.selected(app));
    }

    void show(Runnable saved) {
        LinearLayout layout = ui.column();
        ui.pad(layout, 18, 6);
        count = ui.note("");
        ui.add(layout, count, 6);
        EditText filter = new EditText(app);
        filter.setHint("搜索应用名称或包名");
        filter.setSingleLine();
        filter.setTextSize(15);
        filter.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        ui.add(layout, filter, 8);
        ListView list = new ListView(app);
        list.setAdapter(this);
        list.setDivider(null);
        int available = app.getResources().getConfiguration().screenHeightDp;
        int height = ui.dp(Math.min(360, Math.max(126, available - 334)));
        layout.addView(list, new LinearLayout.LayoutParams(FULL, height, 1));
        empty = ui.center("正在读取可选应用…", 14, MUTED, false);
        layout.addView(empty, FULL, ui.dp(100));
        list.setEmptyView(empty);
        updateCount();
        filter.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int a, int b, int c) {}
            @Override public void onTextChanged(CharSequence s, int a, int b, int c) {}
            @Override public void afterTextChanged(Editable s) { search(s.toString()); }
        });
        list.setOnItemClickListener((parent, row, pos, id) -> {
            Entry item = getItem(pos);
            app.getSystemService(InputMethodManager.class).hideSoftInputFromWindow(filter.getWindowToken(), 0);
            filter.clearFocus();
            if (!selected.remove(item.name) && item.available) selected.add(item.name);
            updateCount();
            notifyDataSetChanged();
        });

        AlertDialog dialog = new AlertDialog.Builder(app).setTitle("选择加速应用")
                .setView(layout).setNegativeButton("取消", null)
                .setPositiveButton("保存", null).create();
        dialog.show();
        if (dialog.getWindow() != null) {
            dialog.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
        }
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(false);
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            if (TurboService.state.connected()) {
                app.toast("请先停止加速");
                return;
            }
            app.prefs.edit().putStringSet(Access.PACKAGES, new HashSet<>(selected)).apply();
            dialog.dismiss();
            saved.run();
        });
        Set<String> previous = new HashSet<>(selected);
        new Thread(() -> {
            try {
                List<Entry> found = installed(previous);
                app.runOnUiThread(() -> {
                    if (app.isDestroyed() || !dialog.isShowing()) return;
                    all = found;
                    search(filter.getText().toString());
                    dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(true);
                });
            } catch (RuntimeException unavailable) {
                app.runOnUiThread(() -> {
                    if (dialog.isShowing()) empty.setText("系统未能提供应用列表，请稍后重试");
                });
            }
        }, "turbo-app-list").start();
    }

    private List<Entry> installed(Set<String> previous) {
        PackageManager pm = app.getPackageManager();
        Intent intent = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER);
        Map<String, Entry> found = new HashMap<>();
        for (ResolveInfo result : pm.queryIntentActivities(intent, 0)) {
            ApplicationInfo info = result.activityInfo.applicationInfo;
            if (info.uid == app.getApplicationInfo().uid || !info.enabled || found.containsKey(info.packageName)) continue;
            String label = pm.getApplicationLabel(info).toString().replace('\n', ' ').trim();
            found.put(info.packageName, new Entry(info.packageName, label, true));
        }
        for (String name : previous) {
            found.putIfAbsent(name, new Entry(name, "已不可用，点击移除", false));
        }
        List<Entry> entries = new ArrayList<>(found.values());
        entries.sort(Comparator.<Entry>comparingInt(e -> Access.GITHUB.equals(e.name) ? 0
                : previous.contains(e.name) ? 1 : 2).thenComparing(e -> e.label, Collator.getInstance()));
        return entries;
    }

    private void search(String text) {
        visible.clear();
        String term = text.trim().toLowerCase(Locale.ROOT);
        for (Entry entry : all) if (entry.search.contains(term)) visible.add(entry);
        empty.setText("没找到应用。请确认已安装在当前用户下。");
        notifyDataSetChanged();
    }

    private void updateCount() {
        count.setText(app.getString(R.string.app_count, selected.size()));
    }

    @Override public int getCount() { return visible.size(); }
    @Override public Entry getItem(int pos) { return visible.get(pos); }
    @Override public long getItemId(int pos) { return pos; }

    @Override public View getView(int position, View reuse, ViewGroup parent) {
        LinearLayout row;
        if (reuse == null) {
            row = ui.row();
            row.setGravity(Gravity.CENTER_VERTICAL);
            ui.pad(row, 4, 11);
            LinearLayout names = ui.column();
            TextView label = ui.text("", 15, WHITE, true);
            label.setMaxLines(1);
            names.addView(label);
            TextView pkg = ui.text("", 12, MUTED, false);
            pkg.setMaxLines(2);
            ui.add(names, pkg, 3);
            ui.flex(row, names);
            CheckBox check = new CheckBox(app);
            check.setFocusable(false);
            check.setClickable(false);
            row.addView(check);
        } else row = (LinearLayout) reuse;
        Entry entry = getItem(position);
        LinearLayout names = (LinearLayout) row.getChildAt(0);
        ((TextView) names.getChildAt(0)).setText(entry.label);
        ((TextView) names.getChildAt(1)).setText(entry.name);
        ((CheckBox) row.getChildAt(1)).setChecked(selected.contains(entry.name));
        return row;
    }
}
