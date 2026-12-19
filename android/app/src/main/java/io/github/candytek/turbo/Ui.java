package io.github.candytek.turbo;

import android.app.Activity;
import android.content.res.ColorStateList;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

final class Ui {
    static final int BG = 0xff0b1321, PANEL = 0xff131f31, EDGE = 0xff233249,
            WHITE = 0xfff3f7fc, MUTED = 0xffa4b5cb, MINT = 0xff59ecc6, DEEP = 0xff092531,
            MINT_BG = 0xff143c3e, BLUE = 0xff8ab7ff, RED = 0xffffa696, DIM = 0xff7f94b0;
    static final int FULL = ViewGroup.LayoutParams.MATCH_PARENT, WRAP = ViewGroup.LayoutParams.WRAP_CONTENT;
    private final Activity activity;
    private final float density;

    Ui(Activity activity) {
        this.activity = activity;
        density = activity.getResources().getDisplayMetrics().density;
    }

    int dp(int n) { return Math.round(n * density); }

    void pad(View v, int horizontal, int vertical) {
        v.setPadding(dp(horizontal), dp(vertical), dp(horizontal), dp(vertical));
    }

    LinearLayout column() {
        LinearLayout v = new LinearLayout(activity);
        v.setOrientation(LinearLayout.VERTICAL);
        return v;
    }

    LinearLayout row() {
        LinearLayout v = new LinearLayout(activity);
        v.setGravity(Gravity.CENTER_VERTICAL);
        return v;
    }

    LinearLayout panel() {
        LinearLayout p = column();
        p.setBackground(shape(PANEL, 20, EDGE));
        pad(p, 16, 14);
        return p;
    }

    LinearLayout page(ScrollView scroll) {
        LinearLayout page = column();
        page.setPadding(dp(20), dp(4), dp(20), dp(18));
        page.setGravity(Gravity.CENTER_HORIZONTAL);
        scroll.setFillViewport(true);
        scroll.setVerticalScrollBarEnabled(false);
        scroll.addView(page, FULL, WRAP);
        return page;
    }

    GradientDrawable shape(int color, int radius, int edge) {
        GradientDrawable d = new GradientDrawable();
        d.setCornerRadius(dp(radius));
        d.setColor(color);
        if (edge != 0) d.setStroke(Math.max(1, dp(1)), edge);
        return d;
    }

    RippleDrawable tap(int color, int radius) {
        return new RippleDrawable(ColorStateList.valueOf(0x306de9cf),
                shape(color, radius, 0), shape(WHITE, radius, 0));
    }

    static void update(TextView view, String value) {
        if (!value.contentEquals(view.getText())) view.setText(value);
    }

    TextView text(String value, int size, int color, boolean bold) {
        TextView v = new TextView(activity);
        v.setText(value);
        v.setTextSize(size);
        v.setTextColor(color);
        v.setGravity(Gravity.CENTER_VERTICAL);
        v.setIncludeFontPadding(false);
        v.setLineSpacing(dp(3), 1);
        if (bold) v.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        return v;
    }

    TextView center(String value, int size, int color, boolean bold) {
        TextView v = text(value, size, color, bold);
        v.setGravity(Gravity.CENTER);
        return v;
    }

    TextView note(String value) {
        return text(value, 13, MUTED, false);
    }

    TextView action(String value, boolean primary, View.OnClickListener listener) {
        TextView button = center(value, primary ? 16 : 14, primary ? DEEP : MINT, true);
        button.setMinHeight(dp(primary ? 50 : 44));
        button.setBackground(tap(primary ? MINT : MINT_BG, 14));
        pad(button, 12, 8);
        button.setOnClickListener(listener);
        button.setFocusable(true);
        return button;
    }

    ImageView icon(int id, int color) {
        ImageView view = new ImageView(activity);
        view.setImageResource(id);
        if (color != 0) view.setColorFilter(color);
        view.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        return view;
    }

    void add(LinearLayout parent, View child, int above) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(FULL, WRAP);
        lp.topMargin = dp(above);
        parent.addView(child, lp);
    }

    void flex(LinearLayout parent, View child) {
        parent.addView(child, new LinearLayout.LayoutParams(0, WRAP, 1));
    }

    void gap(LinearLayout parent, int width) {
        parent.addView(new View(activity), dp(width), 1);
    }

    void separator(LinearLayout parent, int space) {
        View line = new View(activity);
        line.setBackgroundColor(EDGE);
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(FULL, Math.max(1, dp(1)));
        params.setMargins(0, dp(space), 0, dp(space));
        parent.addView(line, params);
    }

    LinearLayout link(int glyph, String name, int color, View.OnClickListener click) {
        LinearLayout row = row();
        row.addView(icon(glyph, color), dp(21), dp(21));
        gap(row, 12);
        flex(row, text(name, 15, WHITE, true));
        row.addView(icon(R.drawable.ic_next, DIM), dp(17), dp(17));
        row.setBackground(tap(0, 10));
        row.setMinimumHeight(dp(48));
        row.setOnClickListener(click);
        row.setFocusable(true);
        return row;
    }
}
