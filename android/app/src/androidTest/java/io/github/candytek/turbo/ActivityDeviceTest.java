package io.github.candytek.turbo;

import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.os.SystemClock;
import android.view.View;
import android.view.ViewGroup;
import android.widget.EditText;
import android.widget.TextView;

import androidx.test.core.app.ActivityScenario;
import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.platform.app.InstrumentationRegistry;

import org.junit.Test;
import org.junit.runner.RunWith;

import java.net.InetSocketAddress;
import java.net.Socket;
import java.util.function.Predicate;

import static org.junit.Assert.*;

@RunWith(AndroidJUnit4.class)
public final class ActivityDeviceTest {
    private static Context context() {
        Context context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        assertTrue(context.getPackageName().endsWith(".dev"));
        return context;
    }

    private static View find(View view, Predicate<View> matches) {
        if (view.getVisibility() != View.VISIBLE) return null;
        if (matches.test(view)) return view;
        if (view instanceof ViewGroup group) {
            for (int i = 0; i < group.getChildCount(); i++) {
                View result = find(group.getChildAt(i), matches);
                if (result != null) return result;
            }
        }
        return null;
    }

    private static View labeled(MainActivity activity, String label) {
        // The window decor can be hidden while the display is dozing. The
        // application's content still has a single selected (visible) tab.
        View view = find(activity.findViewById(android.R.id.content), v ->
                label.contentEquals(v.getContentDescription() == null ? "" : v.getContentDescription())
                || v instanceof TextView t && label.contentEquals(t.getText()));
        assertNotNull(label,view);
        return view;
    }

    private static EditText field(MainActivity activity) {
        return (EditText) labeled(activity,"仓库地址或文件直链");
    }

    @Test public void localShareOnlyPrefillsAndRecreationKeepsDraft() {
        String url = "https://github.com/offline/fixture";
        // Explicit intent to this test APK. No chooser, external app or network.
        Intent incoming = new Intent(context(),MainActivity.class).setAction(Intent.ACTION_SEND)
                .setType("text/plain").putExtra(Intent.EXTRA_TEXT,"test\n" + url + "\n")
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        try (ActivityScenario<MainActivity> scene = ActivityScenario.launch(incoming)) {
            scene.onActivity(app -> {
                assertEquals(url, field(app).getText().toString());
                assertFalse(TurboService.state.active());
                app.select(0);
                labeled(app,"开启加速");
                app.select(2);
                labeled(app,"加速设置");
                app.select(1);
                assertEquals(url, field(app).getText().toString());
            });
            scene.recreate();
            scene.onActivity(app -> {
                assertEquals(url,field(app).getText().toString());
                field(app).setText("https://example.org/unsupported.zip");
                labeled(app,"开始下载").performClick();
                labeled(app,TurboService.explain("url"));
                assertFalse(TurboService.state.active());
            });
        }
    }

    @Test public void existingPreferencesKeepTheirModeAndFreshInstallsStartWithAppSelection() {
        Context context = context();
        SharedPreferences test = context.getSharedPreferences("migration-test", Context.MODE_PRIVATE);
        test.edit().clear().commit();
        try {
            assertEquals(Access.APPS, Access.mode(test));
            test.edit().putBoolean("vpn", true).commit();
            assertEquals(Access.DNS, Access.mode(test));
            test.edit().putBoolean("vpn", false).commit();
            assertEquals(Access.LOCAL, Access.mode(test));
            test.edit().putInt(Access.MODE, Access.APPS).commit();
            assertEquals(Access.APPS, Access.mode(test));
        } finally {
            test.edit().clear().commit();
        }
    }

    @Test public void vpnMessagesDistinguishDnsRelayAndMeasuredSpeed() throws Exception {
        org.json.JSONObject stats = new org.json.JSONObject();
        assertTrue(MainActivity.vpnProgress(stats).contains("等待流量"));
        stats.put("vpn_dns", 1);
        assertTrue(MainActivity.vpnProgress(stats).contains("等待应用"));
        stats.put("vpn_opened", 1);
        assertTrue(MainActivity.vpnProgress(stats).contains("等待服务器"));
        stats.put("vpn_failed", 1);
        assertTrue(MainActivity.vpnProgress(stats).contains("连接失败"));
        stats.put("vpn_received", 1024);
        assertTrue(MainActivity.vpnProgress(stats).contains("已转发"));
        stats.put("vpn_slow", 1);
        assertTrue(MainActivity.vpnProgress(stats).contains("后续新连接"));
        stats.put("vpn_switched", 1);
        assertTrue(MainActivity.vpnProgress(stats).contains("已尝试"));
        stats.put("vpn_retired", 1);
        assertTrue(MainActivity.vpnProgress(stats).contains("停止优选 1 次"));
        stats.put("vpn_retained", 2);
        assertTrue(MainActivity.vpnProgress(stats).contains("达标留用 2 次"));
    }

    private static void awaitProxy(boolean target) {
        long deadline = SystemClock.elapsedRealtime() + 6000;
        while (TurboService.state.connected() != target && SystemClock.elapsedRealtime() < deadline) {
            SystemClock.sleep(40);
        }
        assertEquals(target,TurboService.state.connected());
    }

    @Test public void foregroundProxySurvivesActivityRecreationAndStops() throws Exception {
        Context context = context();
        SharedPreferences prefs = NativeCore.settings(context);
        int previous = prefs.getInt(Access.MODE, -1);
        boolean oldEnhanced = prefs.getBoolean("enhanced",false);
        prefs.edit().putInt(Access.MODE,Access.LOCAL).putBoolean("enhanced",false).commit();
        try (ActivityScenario<MainActivity> scene = ActivityScenario.launch(MainActivity.class)) {
            scene.onActivity(app -> labeled(app,"开启加速").performClick());
            awaitProxy(true);
            scene.recreate();
            scene.onActivity(app -> {
                assertFalse(TurboService.state.vpn);
                assertFalse(TurboService.state.core.optBoolean("enhanced"));
                labeled(app,"停止加速").performClick();
            });
            awaitProxy(false);
            try (Socket client = new Socket()) {
                client.connect(new InetSocketAddress("127.0.0.1",18080),1000);
                fail("proxy port still accepting");
            } catch (java.net.ConnectException expected) {
                assertFalse(TurboService.state.active());
            }
        } finally {
            context.stopService(new Intent(context,TurboService.class));
            SharedPreferences.Editor reset = prefs.edit().putBoolean("enhanced", oldEnhanced);
            if (previous < 0) reset.remove(Access.MODE);
            else reset.putInt(Access.MODE, previous);
            reset.commit();
        }
    }
}
