// SPDX-License-Identifier: MIT OR Apache-2.0

package touchveil;

import java.util.Locale;

/**
 * What happens on the touchscreen. {@code id} tells fingers apart while they are down;
 * {@code x} and {@code y} go from 0 to 1 across the picture (top left is 0, 0);
 * {@code width} and {@code height} come with {@link Kind#HELLO}. Button events carry the
 * button's id; for {@link Kind#BUTTON_TOGGLE} {@link #on()} says how it was switched.
 */
public record Event(Kind kind, int id, float x, float y, int width, int height) {
    public enum Kind {
        /** No event. */
        NONE,
        /** width × height: the picture's size on the touchscreen in pixels. */
        HELLO,
        /** The picture is shown fullscreen now. */
        SHOWN,
        /** It is not any more. */
        HIDDEN,
        /** Finger id came down at x, y. */
        DOWN,
        /** Finger id moved to x, y. */
        MOVE,
        /** Finger id lifted. */
        UP,
        /** Touchveil took finger id back (its panel gesture): forget it, no release. */
        CANCEL,
        /** A finger came down on button id (library version 3). */
        BUTTON_DOWN,
        /** It lifted on button id: the button was pressed. */
        BUTTON_UP,
        /** It slid off button id or was taken back: no press. */
        BUTTON_CANCEL,
        /** Toggle button id was switched; {@link Event#on()} says how. */
        BUTTON_TOGGLE;

        static Kind of(int value) {
            Kind[] all = values();
            return value >= 0 && value < all.length ? all[value] : NONE;
        }
    }

    /** {@link Kind#BUTTON_TOGGLE}: the toggle is on now. */
    public boolean on() {
        return x != 0;
    }

    /**
     * One line, as the examples print it: "down 0 0.500 0.250", "hello 1280 720", "shown",
     * "button 1 up", "button 2 toggle 1".
     */
    @Override
    public String toString() {
        String name = kind.name().toLowerCase(Locale.ROOT);
        return switch (kind) {
            case BUTTON_DOWN -> "button " + id + " down";
            case BUTTON_UP -> "button " + id + " up";
            case BUTTON_CANCEL -> "button " + id + " cancel";
            case BUTTON_TOGGLE -> "button " + id + " toggle " + (on() ? 1 : 0);
            case HELLO -> name + " " + width + " " + height;
            case DOWN, MOVE -> String.format(Locale.ROOT, "%s %d %.3f %.3f", name, id, x, y);
            case UP, CANCEL -> name + " " + id;
            default -> name;
        };
    }
}
