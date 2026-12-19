package io.github.candytek.turbo;

import android.app.Activity;
import android.os.Bundle;
import android.os.SystemClock;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.InetAddress;
import java.net.URL;
import java.security.MessageDigest;
import java.util.Locale;
import java.util.zip.ZipInputStream;

import javax.net.ssl.HttpsURLConnection;

/** Manual, opt-in cross-UID test. No intent inputs or automatic requests.
 * The API domain is checked using DNS only. No credentials or custom CA. */
public final class VpnProbeActivity extends Activity {
    // Same immutable fixture and local reference digest as bench/cases.json.
    private static final String LARGE = "https://codeload.github.com/curl/curl/zip/1c3149881769e7bd79b072e48374e4c2b3678b2f";
    private static final String DIGEST = "fc51d6b4ad177c505a51486bcaf074f6cda19ec966df55629acc30eaa178c83d";
    private static final String SMALL = "https://codeload.github.com/octocat/Hello-World/zip/HEAD";
    private TextView result;
    private boolean busy;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(36, 100, 36, 36);
        TextView title = new TextView(this);
        title.setText("Turbo VPN Check   ·   UID " + android.os.Process.myUid());
        title.setTextSize(19);
        root.addView(title);
        Button resolve = new Button(this);
        resolve.setText("DNS only");
        resolve.setOnClickListener(v -> check(null));
        root.addView(resolve);
        Button zip = new Button(this);
        zip.setText("GET public ZIP (octocat/Hello-World)");
        zip.setOnClickListener(v -> check(SMALL));
        root.addView(zip);
        Button bulk = new Button(this);
        bulk.setText("GET fixed curl ZIP (6 MiB)");
        bulk.setOnClickListener(v -> check(LARGE));
        root.addView(bulk);
        result = new TextView(this);
        result.setTextSize(16);
        root.addView(result);
        setContentView(root);
    }

    private void check(String url) {
        if (busy) return;
        busy = true;
        result.setText("Checking…");
        new Thread(() -> {
            StringBuilder summary = new StringBuilder();
            try {
                if (url != null) download(url, summary);
                else for (String domain : new String[]{"api.github.com", "codeload.github.com", "example.org"}) {
                    summary.append(domain).append(" = ");
                    try {
                        summary.append(InetAddress.getByName(domain).getHostAddress());
                    } catch (IOException e) {
                        summary.append(e.getClass().getSimpleName());
                    }
                    summary.append('\n');
                }
            } catch (Exception failure) {
                summary.append(failure.getClass().getSimpleName()).append(' ').append(failure.getMessage());
            }
            runOnUiThread(() -> { busy = false; result.setText(summary); });
        }, "vpn-probe").start();
    }

    private void download(String fixture, StringBuilder summary) throws Exception {
        long start = SystemClock.elapsedRealtime();
        URL url = new URL(fixture);
        HttpsURLConnection conn = (HttpsURLConnection) url.openConnection();
        conn.setRequestProperty("Connection", "close");
        conn.setConnectTimeout(18000);
        conn.setReadTimeout(20000);
        conn.setUseCaches(false);
        conn.setInstanceFollowRedirects(false);
        try {
            int status = conn.getResponseCode();
            summary.append("HTTP ").append(status).append(" / ").append(conn.getCipherSuite()).append('\n');
            if (status != 200) return;
            ByteArrayOutputStream bytes = new ByteArrayOutputStream();
            try (InputStream in = conn.getInputStream()) {
                byte[] buf = new byte[8192];
                int n;
                while ((n = in.read(buf)) != -1) {
                    if (bytes.size() + n > 8 * 1024 * 1024) throw new IOException("Unexpected fixture size");
                    bytes.write(buf, 0, n);
                }
            }
            summary.append(bytes.size()).append(" bytes in ").append(SystemClock.elapsedRealtime()-start).append(" ms\n");
            byte[] zip = bytes.toByteArray();
            StringBuilder hash = new StringBuilder();
            for (byte b : MessageDigest.getInstance("SHA-256").digest(zip)) {
                hash.append(String.format(Locale.ROOT, "%02x", b));
            }
            if (fixture.equals(LARGE) && (zip.length != 6240620 || !DIGEST.contentEquals(hash))) {
                throw new IOException("Size or SHA-256 mismatch " + hash);
            }
            int files = 0, total = 0;
            try (ZipInputStream archive = new ZipInputStream(new ByteArrayInputStream(zip))) {
                byte[] block = new byte[16384];
                while (archive.getNextEntry() != null) {
                    files++;
                    int n;
                    while ((n = archive.read(block)) != -1) {
                        total += n;
                        if (total > 128 * 1024 * 1024) throw new IOException("Too large");
                    }
                }
            }
            if (files == 0 || total == 0) throw new IOException("Empty ZIP");
            summary.append("ZIP OK / ").append(files).append(" entries\n").append(hash);
        } finally {
            conn.disconnect();
        }
    }
}
