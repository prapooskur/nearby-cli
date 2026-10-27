// Test-only adapter to Google's separately downloaded UKEY2 reference library.
// This file contains no implementation of UKEY2 or SecureMessage.
import com.google.security.cryptauth.lib.securegcm.D2DConnectionContext;
import com.google.security.cryptauth.lib.securegcm.Ukey2Handshake;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.nio.charset.StandardCharsets;

public final class Ukey2Peer {
    private static final DataInputStream input = new DataInputStream(System.in);
    private static final DataOutputStream output = new DataOutputStream(System.out);

    private static byte[] read() throws Exception {
        int length = input.readInt();
        if (length < 1 || length > 1024 * 1024) throw new IllegalArgumentException("bad length");
        byte[] data = new byte[length];
        input.readFully(data);
        return data;
    }

    private static void write(byte[] data) throws Exception {
        output.writeInt(data.length);
        output.write(data);
        output.flush();
    }

    public static void main(String[] args) throws Exception {
        boolean initiator = args.length > 0 && args[0].equals("initiator");
        Ukey2Handshake handshake = initiator
            ? Ukey2Handshake.forInitiator(Ukey2Handshake.HandshakeCipher.P256_SHA512)
            : Ukey2Handshake.forResponder(Ukey2Handshake.HandshakeCipher.P256_SHA512);
        if (initiator) {
            write(handshake.getNextHandshakeMessage());
            handshake.parseHandshakeMessage(read());
            write(handshake.getNextHandshakeMessage());
        } else {
            handshake.parseHandshakeMessage(read());
            write(handshake.getNextHandshakeMessage());
            handshake.parseHandshakeMessage(read());
        }
        byte[] authentication = handshake.getVerificationString(32);
        int hash = 0, multiplier = 1;
        for (byte b : authentication) {
            hash = (hash + b * multiplier) % 9973;
            multiplier = (multiplier * 31) % 9973;
        }
        // Test-only out-of-band PIN comparison. Never used by the application.
        write(String.format(java.util.Locale.ROOT, "%04d", Math.abs(hash)).getBytes(StandardCharsets.US_ASCII));
        handshake.verifyHandshake();
        D2DConnectionContext context = handshake.toConnectionContext();
        for (int i = 0; i < 4; i++) {
            byte[] plain = context.decodeMessageFromPeer(read());
            write(context.encodeMessageToPeer(plain));
        }
    }
}
