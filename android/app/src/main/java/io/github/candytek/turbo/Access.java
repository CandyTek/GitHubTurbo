package io.github.candytek.turbo;

import android.content.Context;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;

import java.util.Collections;
import java.util.HashSet;
import java.util.Set;

/** The selected mode is a preference. No VPN starts without a user action. */
final class Access {
    static final int APPS = 0, DNS = 1, LOCAL = 2;
    static final String MODE = "access", PACKAGES = "vpn_packages";
    static final String GITHUB = "com.github.android";

    private Access() {}

    static int mode(SharedPreferences prefs) {
        // Preserve an explicit choice from the previous two-mode app.
        int previous = prefs.contains("vpn") ? prefs.getBoolean("vpn", false) ? DNS : LOCAL : APPS;
        return prefs.getInt(MODE, previous);
    }

    static Set<String> selected(Context context) {
        SharedPreferences prefs = NativeCore.settings(context);
        if (prefs.contains(PACKAGES)) {
            return new HashSet<>(prefs.getStringSet(PACKAGES, Collections.emptySet()));
        }
        try {
            if (context.getPackageManager().getApplicationInfo(GITHUB, 0).enabled) {
                return Collections.singleton(GITHUB);
            }
        } catch (PackageManager.NameNotFoundException ignored) {}
        return Collections.emptySet();
    }

    static String summary(Context context, Set<String> selected) {
        if (selected.isEmpty()) return "尚未选择应用";
        if (selected.size() > 1) return selected.contains(GITHUB)
                ? "GitHub 等 " + selected.size() + " 个应用" : "已选 " + selected.size() + " 个应用";
        String name = selected.iterator().next();
        try {
            PackageManager pm = context.getPackageManager();
            return pm.getApplicationLabel(pm.getApplicationInfo(name, 0)).toString();
        } catch (PackageManager.NameNotFoundException missing) {
            return "应用已卸载，请重新选择";
        }
    }
}
