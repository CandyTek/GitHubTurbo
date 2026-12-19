package io.github.candytek.turbo;

import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.content.SharedPreferences;
import android.database.Cursor;
import android.net.Uri;
import android.os.Environment;
import android.os.ParcelFileDescriptor;
import android.provider.MediaStore;

import org.json.JSONObject;

import java.io.IOException;
import java.util.Locale;

/** Publish only fully written downloads. Never accept an output path or URI from an intent. */
final class DownloadFile {
    private static final String PENDING = "pending";
    private static final Uri DOWNLOADS = MediaStore.Downloads.EXTERNAL_CONTENT_URI;
    private static final String DIRECTORY = Environment.DIRECTORY_DOWNLOADS + "/GitHubTurbo/";
    private final Context context;
    private final ContentResolver resolver;
    private final SharedPreferences prefs;
    final String name;
    private final Uri uri;

    static DownloadFile start(Context context, String url) throws IOException {
        DownloadFile pending = new DownloadFile(context, url);
        try (ParcelFileDescriptor fd = pending.open()) {
            // Rust duplicates this descriptor before returning.
            NativeCore.request("download", "url", url, "fd", fd.getFd());
            return pending;
        } catch (IOException | RuntimeException failure) {
            try { NativeCore.request("cancel"); } catch (IOException ignored) {}
            pending.discard();
            throw new IOException("storage", failure);
        }
    }

    DownloadFile(Context context, String url) throws IOException {
        this.context = context;
        resolver = context.getContentResolver();
        prefs = NativeCore.settings(context);
        name = NativeCore.request("describe", "url", url).optString("name");
        ContentValues row = new ContentValues();
        row.put(MediaStore.MediaColumns.DISPLAY_NAME, name);
        row.put(MediaStore.MediaColumns.RELATIVE_PATH, DIRECTORY);
        row.put(MediaStore.MediaColumns.MIME_TYPE, mime(name));
        row.put(MediaStore.MediaColumns.IS_PENDING, 1);
        uri = resolver.insert(DOWNLOADS, row);
        if (uri == null) throw new IOException("storage");
        if (!prefs.edit().putString(PENDING, uri.toString()).commit()) {
            resolver.delete(uri, null, null);
            throw new IOException("storage");
        }
    }

    ParcelFileDescriptor open() throws IOException {
        ParcelFileDescriptor fd = resolver.openFileDescriptor(uri, "w");
        if (fd == null) throw new IOException("storage");
        return fd;
    }

    private static String mime(String name) {
        String value = name.toLowerCase(Locale.ROOT);
        if (value.endsWith(".zip")) return "application/zip";
        if (value.endsWith(".gz")) return "application/gzip";
        if (value.endsWith(".apk")) return "application/vnd.android.package-archive";
        return "application/octet-stream";
    }

    /** On process death leave completed files alone, including the publish/commit window. */
    static void recover(Context context) {
        SharedPreferences prefs = NativeCore.settings(context);
        String stored = prefs.getString(PENDING, "");
        if (stored.isEmpty()) return;
        ContentResolver resolver = context.getContentResolver();
        Uri uri = Uri.parse(stored);
        try {
            boolean discard = false;
            try (Cursor row = resolver.query(uri, new String[]{MediaStore.MediaColumns.IS_PENDING,
                    MediaStore.MediaColumns.RELATIVE_PATH, MediaStore.MediaColumns.OWNER_PACKAGE_NAME},
                    null, null, null)) {
                if (row == null) return;
                if (row.moveToFirst()) {
                    discard = row.getInt(0) != 0 && DIRECTORY.equals(row.getString(1))
                        && context.getPackageName().equals(row.getString(2));
                }
            }
            if (discard) resolver.delete(uri, null, null);
            prefs.edit().remove(PENDING).apply();
        } catch (RuntimeException ignored) {
            // The provider can clean up expired pending items if the volume is unavailable.
        }
    }

    void discard() {
        recover(context);
    }

    void publish(JSONObject result) throws IOException {
        // Pending SIZE metadata can lag the actual file. Check the descriptor
        // before removing IS_PENDING so an incomplete file is never visible.
        try (ParcelFileDescriptor fd = resolver.openFileDescriptor(uri, "r")) {
            if (fd == null) throw new IOException("storage");
            long bytes = fd.getStatSize();
            if (bytes >= 0 && bytes != result.optLong("received")) throw new IOException("length");
        }
        ContentValues changes = new ContentValues();
        changes.put(MediaStore.MediaColumns.IS_PENDING, 0);
        if (resolver.update(uri, changes, null, null) != 1) throw new IOException("storage");
        // MediaStore only applies the final "(1)" suffix at publication.
        String actual = name;
        try (Cursor row = resolver.query(uri, new String[]{MediaStore.MediaColumns.DISPLAY_NAME},
                null, null, null)) {
            if (row != null && row.moveToFirst() && !row.isNull(0)) actual = row.getString(0);
        } catch (RuntimeException ignored) {
            // The URI is already public and still provides the authoritative path.
        }
        prefs.edit().remove(PENDING).putString("lastName", actual)
            .putString("lastUri", uri.toString()).putLong("lastSize", result.optLong("received"))
            .putLong("lastMs", result.optLong("ms")).putLong("firstMs", result.optLong("first_ms"))
            .putString("lastHash", result.optString("detail"))
            .apply();
    }
}
