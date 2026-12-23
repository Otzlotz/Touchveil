// SPDX-License-Identifier: MIT OR Apache-2.0

package touchveil;

/** A call into libtouchveil failed; the message says why. */
public class TouchveilException extends RuntimeException {
    private static final long serialVersionUID = 1L;

    public TouchveilException(String message) {
        super(message);
    }
}
