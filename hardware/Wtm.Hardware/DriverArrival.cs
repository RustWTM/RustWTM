namespace Wtm.Hardware;

// Decides when a helper that started without the PawnIO driver should be
// started again, because the driver has been installed since.
internal sealed class DriverArrival
{
    // Setup may register the driver before it runs. Starting too early would
    // take the zeros the library then reads for measured values.
    private const long SettleMs = 15_000;
    private long? since;

    public bool Ready(bool registered, int leases, long now)
    {
        if (!registered) { since = null; return false; }
        since ??= now;
        // A restart returns fans to their default: wait until none is driven.
        return leases == 0 && now - since >= SettleMs;
    }

    public static void Test()
    {
        static void Check(bool condition) { if (!condition) throw new Exception("Driver arrival assertion failed"); }
        var arrival = new DriverArrival();
        Check(!arrival.Ready(false, 0, 0));
        Check(!arrival.Ready(true, 0, 1_000));
        Check(!arrival.Ready(true, 0, 15_999));
        Check(!arrival.Ready(true, 1, 20_000)); // A fan is under software control.
        Check(arrival.Ready(true, 0, 20_000));
        Check(!arrival.Ready(false, 0, 21_000)); // Removed or rolled back.
        Check(!arrival.Ready(true, 0, 22_000));
        Check(arrival.Ready(true, 0, 37_000));
    }
}
