package io.github.candytek.turbo;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.RadialGradient;
import android.graphics.RectF;
import android.graphics.Shader;
import android.graphics.Typeface;
import android.view.View;
import android.widget.Button;

/** Scales a single drawing to both compact and large displays. */
final class PowerDial extends View {
    private final Paint brush = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final RectF glyph = new RectF(-18, -33, 18, 3);
    private final RectF orbit = new RectF(-84, -84, 84, 84);
    private RadialGradient halo;
    private LinearGradient face, rim;
    private int phase = -1;

    PowerDial(Context context) {
        super(context);
        setFocusable(true);
        setClickable(true);
        brush.setStrokeCap(Paint.Cap.ROUND);
        brush.setTextAlign(Paint.Align.CENTER);
        brush.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        state(false, false);
    }

    void state(boolean connected, boolean waiting) {
        int next = waiting ? 1 : connected ? 2 : 0;
        if (phase == next) return;
        phase = next;
        setContentDescription(label());
        halo = new RadialGradient(0, 0, 112, connected ? 0x8844ffd0 : 0x444985fa,
                0x0040e6cd, Shader.TileMode.CLAMP);
        rim = new LinearGradient(-65, 70, 70, -65,
                connected ? 0xff71baff : 0xff3b6690, 0xff55f4cd, Shader.TileMode.CLAMP);
        face = new LinearGradient(-65, -68, 60, 65, connected ? 0xff58edca : 0xff1d3b4d,
                connected ? 0xff3bcdb3 : 0xff101e31, Shader.TileMode.CLAMP);
        invalidate();
    }

    private String label() {
        return phase == 1 ? "处理中" : phase == 2 ? "停止加速" : "开启加速";
    }

    @Override public CharSequence getAccessibilityClassName() { return Button.class.getName(); }

    @Override protected void drawableStateChanged() {
        super.drawableStateChanged();
        invalidate();
    }

    @Override protected void onDraw(Canvas canvas) {
        canvas.save();
        canvas.translate(getWidth() / 2f, getHeight() / 2f);
        float scale = Math.min(getWidth(), getHeight()) / 220f * (isPressed() ? .965f : 1);
        canvas.scale(scale, scale);
        brush.setStyle(Paint.Style.FILL);
        brush.setShader(halo);
        canvas.drawCircle(0, 0, 112, brush);
        brush.setShader(null);
        brush.setStyle(Paint.Style.STROKE);
        brush.setStrokeWidth(1.5f);
        for (int i = 0; i < 72; i++) {
            brush.setColor(i % 6 == 0 ? 0xff6488a9 : 0xff2b455a);
            if (phase == 2 && (i < 16 || i >= 56)) brush.setColor(0xff5aedcd);
            canvas.drawLine(0, -93, 0, i % 6 == 0 ? -100 : -96, brush);
            canvas.rotate(5);
        }
        brush.setStrokeWidth(1.4f);
        brush.setColor(0xff284355);
        canvas.drawCircle(0, 0, 84, brush);
        brush.setShader(rim);
        brush.setStrokeWidth(isFocused() ? 4.5f : 2.5f);
        canvas.drawArc(orbit, 140, phase == 2 ? 260 : 110, false, brush);
        canvas.drawArc(orbit, 290, 110, false, brush);
        brush.setStyle(Paint.Style.FILL);
        brush.setShader(face);
        canvas.drawCircle(0, 0, 74, brush);
        brush.setShader(rim);
        brush.setStyle(Paint.Style.STROKE);
        brush.setStrokeWidth(1);
        canvas.drawCircle(0, 0, 74, brush);
        brush.setShader(null);
        brush.setStrokeWidth(4.4f);
        brush.setColor(phase == 2 ? 0xff0c2932 : 0xff60f3cd);
        canvas.drawArc(glyph, -55, 290, false, brush);
        canvas.drawLine(0, -38, 0, -17, brush);
        brush.setStyle(Paint.Style.FILL);
        brush.setTextSize(16);
        if (phase != 2) brush.setColor(0xfff4f9ff);
        canvas.drawText(label(), 0, 34, brush);
        canvas.restore();
    }
}
