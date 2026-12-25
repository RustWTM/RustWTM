namespace Wtm.Hardware;

// Loads the drives apart from everything else. The library asks each one for
// its data before it returns, and a sleeping or unusual USB drive can keep it
// waiting for longer than a client waits for a sample: the other sensors must
// not wait with it.
internal sealed class Drives
{
    public const string Silent = "A drive does not answer. Drive temperatures are missing until it does.";
    private const long PatienceMs = 60_000;
    private readonly ManualResetEventSlim done = new();
    private readonly long started;
    private volatile string? error;

    public Drives(Action load, long now)
    {
        started = now;
        // A background thread: one that never returns does not keep the helper alive.
        new Thread(() =>
        {
            try { load(); }
            catch (Exception e) { error = "Drives: " + e.Message; }
            done.Set();
        }) { IsBackground = true, Name = "drives" }.Start();
    }

    // Most drives answer at once, and a one-shot read has only one sample.
    public void Wait(int milliseconds) => done.Wait(milliseconds);

    public string? Problem(long now) =>
        done.IsSet ? error : now - started >= PatienceMs ? Silent : null;

    public static void Test()
    {
        static void Check(bool condition) { if (!condition) throw new Exception("Drive loading assertion failed"); }
        using var answer = new ManualResetEventSlim();
        var slow = new Drives(answer.Wait, 0);
        slow.Wait(20);
        Check(slow.Problem(59_999) == null);
        Check(slow.Problem(60_000) == Silent);
        answer.Set();
        slow.Wait(10_000);
        Check(slow.Problem(60_000) == null);
        var broken = new Drives(() => throw new InvalidOperationException("injected"), 0);
        broken.Wait(10_000);
        Check(broken.Problem(0) == "Drives: injected");
    }
}
