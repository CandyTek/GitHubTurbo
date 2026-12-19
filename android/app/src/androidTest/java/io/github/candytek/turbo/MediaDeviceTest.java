package io.github.candytek.turbo;

import android.content.Context;
import android.content.SharedPreferences;
import android.database.Cursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.MediaStore;

import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.platform.app.InstrumentationRegistry;

import org.json.JSONObject;
import org.junit.After;
import org.junit.Before;
import org.junit.Test;
import org.junit.runner.RunWith;

import java.io.IOException;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.List;
import java.util.UUID;

import static org.junit.Assert.*;

/** Exercises the actual Android downloads provider with private test rows. */
@RunWith(AndroidJUnit4.class)
public final class MediaDeviceTest {
    private final List<Uri> created = new ArrayList<>();
    private Context context;
    private SharedPreferences prefs;
    private String input;

    @Before public void setup() {
        context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        assertTrue(context.getPackageName().endsWith(".dev"));
        assertFalse(TurboService.state.active());
        prefs = NativeCore.settings(context);
        assertFalse(prefs.contains("pending"));
        input = "https://github.com/offline/test/releases/download/local/test-" + UUID.randomUUID() + ".tar.gz";
    }

    @After public void cleanup() {
        for (Uri uri : created) {
            context.getContentResolver().delete(uri,null,null);
            if (uri.toString().equals(prefs.getString("pending",""))) prefs.edit().remove("pending").apply();
            if (uri.toString().equals(prefs.getString("lastUri",""))) {
                prefs.edit().remove("lastUri").remove("lastName").remove("lastSize")
                        .remove("firstMs").remove("lastMs").remove("lastHash").apply();
            }
        }
    }

    private DownloadFile stage() throws IOException {
        DownloadFile file = new DownloadFile(context,input);
        created.add(Uri.parse(prefs.getString("pending","")));
        try (OutputStream out = new ParcelFileDescriptor.AutoCloseOutputStream(file.open())) {
            out.write(new byte[]{1,2,3,4});
        }
        return file;
    }

    private String stored(int index, boolean pending) {
        try (Cursor row = context.getContentResolver().query(created.get(index),
                new String[]{MediaStore.MediaColumns.DISPLAY_NAME, MediaStore.MediaColumns.IS_PENDING},
                null,null,null)) {
            assertNotNull(row);
            if (!row.moveToFirst()) return null;
            assertEquals(pending, row.getInt(1) == 1);
            return row.getString(0);
        }
    }

    @Test public void providerCollisionKeepsBothFilesAndRecordsActualName() throws Exception {
        JSONObject stats = new JSONObject().put("received",4).put("detail","test").put("ms",12);
        stage().publish(stats);
        String first = stored(0,false);
        assertNotNull(first);
        assertEquals(first, prefs.getString("lastName",""));
        stage().publish(stats);
        String second = stored(1,false);
        assertNotNull(second);
        assertNotEquals(first,second);
        assertEquals(second, prefs.getString("lastName",""));
        assertEquals(first,stored(0,false));
        assertFalse(prefs.contains("pending"));
        // Simulate a process kill after publish but before the preference edit.
        prefs.edit().putString("pending",created.get(1).toString()).commit();
        DownloadFile.recover(context);
        assertFalse(prefs.contains("pending"));
        assertEquals(second,stored(1,false));
    }

    @Test public void cancelAndProcessRestartRemoveOnlyPendingRows() throws Exception {
        DownloadFile file = stage();
        assertNotNull(stored(0,true));
        file.discard();
        assertNull(stored(0,true));
        assertFalse(prefs.contains("pending"));
        stage();
        DownloadFile.recover(context);
        assertNull(stored(1,true));
        assertFalse(prefs.contains("pending"));
    }

    @Test public void rejectsShortOrUntrustedFiles() throws Exception {
        try { new DownloadFile(context,"https://example.org/file"); fail("foreign URL accepted"); }
        catch (IOException e) { assertEquals("url",e.getMessage()); }
        assertFalse(prefs.contains("pending"));
        DownloadFile file = stage();
        try {
            file.publish(new JSONObject().put("received",5));
            fail("partial file published");
        } catch (IOException e) { assertEquals("length",e.getMessage()); }
        assertNotNull(stored(0,true));
        file.discard();
        assertNull(stored(0,true));
    }
}
