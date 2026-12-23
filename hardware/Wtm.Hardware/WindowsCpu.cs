using System.Globalization;
using System.Runtime.InteropServices;

namespace Wtm.Hardware;

// ARM64: keep one Windows Performance Data Helper query for the lifetime of
// the provider. Each group is optional, including on machines without EMI.
internal sealed class WindowsCpu : IDisposable
{
    internal enum Counter { Frequency, Load, Power, Temperature }
    private readonly List<(Counter Kind, nint Handle)> counters = [];
    private nint query;

    internal WindowsCpu()
    {
        if (PdhOpenQueryW(0, 0, out var handle) != 0) return;
        query = handle;
        Add(Counter.Frequency, @"\Processor Information(*)\Actual Frequency");
        Add(Counter.Load, @"\Processor Information(*)\% Processor Time");
        Add(Counter.Power, @"\Energy Meter(*)\Power");
        Add(Counter.Temperature, @"\Thermal Zone Information(*)\High Precision Temperature");
        PdhCollectQueryData(query);
    }

    private void Add(Counter kind, string path)
    {
        if (PdhAddEnglishCounterW(query, path, 0, out var handle) == 0)
            counters.Add((kind, handle));
    }

    public void Dispose()
    {
        if (query != 0) PdhCloseQuery(query); // also releases the counters
        query = 0;
    }

    internal void Sample(List<Reading> readings)
    {
        if (query == 0 || PdhCollectQueryData(query) != 0) return;
        // A fixed buffer bounds both the native allocation and the number
        // of returned instances. Skip a group if it doesn't fit.
        const uint capacity = 64 * 1024;
        const uint formatDouble = 0x200;
        int stride = Marshal.SizeOf<Item>();
        var buffer = Marshal.AllocHGlobal((int)capacity);
        try
        {
            foreach (var (kind, counter) in counters)
            {
                uint size = capacity;
                if (PdhGetFormattedCounterArrayW(counter, formatDouble, ref size, out var count, buffer) != 0
                    || count > capacity / stride) continue;
                for (int i = 0; i < count; ++i)
                {
                    var item = Marshal.PtrToStructure<Item>(buffer + i * stride);
                    // PDH_CSTATUS_VALID_DATA or PDH_CSTATUS_NEW_DATA
                    if (item.Status > 1 || Marshal.PtrToStringUni(item.Name) is not { Length: > 0 } name) continue;
                    if (ConvertReading(kind, name, item.Value) is { } reading) readings.Add(reading);
                }
            }
        }
        finally { Marshal.FreeHGlobal(buffer); }
    }

    internal static string Notice(List<Reading> readings)
    {
        if (!readings.Any(r => r.Id.StartsWith("/windows/cpu/", StringComparison.Ordinal)))
            return "Windows returned no CPU performance counters.";
        return readings.Any(r => r.Id.StartsWith("/windows/thermal/", StringComparison.Ordinal))
            ? "Windows reports thermal zones by firmware name. CPU die temperature is unconfirmed."
            : "";
    }

    internal static Reading? ConvertReading(Counter kind, string name, double value)
    {
        const string cpu = "CPU (Windows)";
        const string cluster = "CPU_CLUSTER_";
        if (!double.IsFinite(value) || value < 0 || value > float.MaxValue) return null;
        switch (kind)
        {
            case Counter.Frequency when value > 0:
                // Skip group totals. Windows identifies logical processors as group,index.
                var parts = name.Split(',');
                if (parts.Length != 2 || !Index(parts[0]) || !Index(parts[1])) return null;
                return new($"/windows/cpu/clock/{name}", cpu, $"Processor {parts[0]}:{parts[1]}", "clock", (float)value);
            case Counter.Load when name.Equals("_Total", StringComparison.OrdinalIgnoreCase) && value <= 100:
                return new("/windows/cpu/load/total", cpu, "Total load", "load", (float)value);
            case Counter.Power when name.StartsWith(cluster, StringComparison.OrdinalIgnoreCase):
                // The Energy Meter also includes whole-system and USB rails.
                string index = name[cluster.Length..];
                if (!Index(index)) return null;
                return new($"/windows/cpu/power/{index}", cpu, $"Cluster {index}", "power", (float)(value / 1000));
            case Counter.Temperature:
                // Tenths of a kelvin. Inactive zones commonly return zero.
                double celsius = value / 10 - 273.15;
                if (celsius is < -50 or > 150) return null;
                string zone = name.ToUpperInvariant();
                return new($"/windows/thermal/{zone}", "Thermal zones (ACPI)", zone, "temperature", (float)celsius);
            default: return null;
        }
        static bool Index(string s) => uint.TryParse(s, NumberStyles.None, CultureInfo.InvariantCulture, out _);
    }

    // PDH_FMT_COUNTERVALUE_ITEM_W for PDH_FMT_DOUBLE on 64-bit Windows.
    [StructLayout(LayoutKind.Sequential)]
    private struct Item
    {
        internal nint Name;
        internal uint Status;
        internal double Value;
    }

    [DllImport("pdh.dll", ExactSpelling = true)]
    [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
    private static extern uint PdhOpenQueryW(nint source, nuint user, out nint query);

    [DllImport("pdh.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
    private static extern uint PdhAddEnglishCounterW(nint query, string path, nuint user, out nint counter);

    [DllImport("pdh.dll", ExactSpelling = true)]
    [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
    private static extern uint PdhCollectQueryData(nint query);

    [DllImport("pdh.dll", ExactSpelling = true)]
    [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
    private static extern uint PdhGetFormattedCounterArrayW(nint counter, uint format, ref uint size, out uint count, nint buffer);

    [DllImport("pdh.dll", ExactSpelling = true)]
    [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
    private static extern uint PdhCloseQuery(nint query);
}
