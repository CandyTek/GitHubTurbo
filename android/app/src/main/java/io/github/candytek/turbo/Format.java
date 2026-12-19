package io.github.candytek.turbo;

import java.util.Locale;

final class Format {
    private static final String[] UNITS = {"B", "KiB", "MiB", "GiB", "TiB"};
    private Format() {}

    static int percent(long received, long size) {
        return size <= 0 ? 0 : (int) Math.min(100, Math.max(0, received * 100.0 / size));
    }

    static String bytes(long count) {
        double size = Math.max(0, count);
        int unit = 0;
        while (size >= 1024 && unit < UNITS.length - 1) {
            size /= 1024;
            unit++;
        }
        return String.format(Locale.US, unit == 0 || size >= 100 ? "%.0f %s" : "%.1f %s", size, UNITS[unit]);
    }

    static String duration(long seconds) {
        return String.format(Locale.US, "%02d:%02d:%02d", seconds / 3600, seconds / 60 % 60, seconds % 60);
    }
}
