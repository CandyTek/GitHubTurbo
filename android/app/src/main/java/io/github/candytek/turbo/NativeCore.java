package io.github.candytek.turbo;

import android.content.Context;
import android.content.SharedPreferences;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.io.IOException;

/** One library per UI process. Only the service starts or stops the engine. */
final class NativeCore {
    static { System.loadLibrary("github_turbo"); }

    private NativeCore() {}
    private static native String call(String command);
    static native boolean isTarget(byte[] packet);
    static native byte[] resolve(byte[] packet);

    static final String[] OPTIONS = {"download_boost", "archive_race", "git_race", "repo_boost"};

    static SharedPreferences settings(Context context) {
        return context.getSharedPreferences("turbo", Context.MODE_PRIVATE);
    }

    static File certificate(Context context) {
        return new File(context.getNoBackupFilesDir(), "tls/ca.pem");
    }

    static JSONObject configure(Context context, String op) throws IOException {
        SharedPreferences prefs = settings(context);
        return request(op,
            "directory", certificate(context).getParent(),
            "enhanced", Access.mode(prefs) != Access.APPS && prefs.getBoolean("enhanced", false),
            "vpn_verified", prefs.getBoolean("vpn_verified", false),
            OPTIONS[0], prefs.getBoolean(OPTIONS[0], false),
            OPTIONS[1], prefs.getBoolean(OPTIONS[1], false),
            OPTIONS[2], prefs.getBoolean(OPTIONS[2], false),
            OPTIONS[3], prefs.getBoolean(OPTIONS[3], false));
    }

    static JSONObject request(String op, Object... fields) throws IOException {
        try {
            JSONObject json = new JSONObject().put("op", op);
            for (int i = 0; i < fields.length; i += 2) {
                json.put((String) fields[i], fields[i + 1]);
            }
            String reply = call(json.toString());
            if (reply == null) throw new IOException("state");
            JSONObject result = new JSONObject(reply);
            if (!result.optBoolean("ok")) throw new IOException(result.optString("error", "state"));
            return result;
        } catch (JSONException badReply) {
            throw new IOException("state", badReply);
        }
    }
}
