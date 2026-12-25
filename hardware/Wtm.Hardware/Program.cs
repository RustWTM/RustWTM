using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text.Json;
using LibreHardwareMonitor.Hardware;
using Microsoft.Win32;

namespace Wtm.Hardware;

internal sealed record Reading(string Id, string Device, string Name, string Kind, float? Value);
internal sealed record Channel(string Id, string Device, string Name, float MinPercent, float MaxPercent, bool Writable, string Reason);
internal sealed record Report(string Provider, long SampledAtMs, List<Reading> Sensors, List<Channel> Channels, string Notice);

internal static class Program
{
    private static readonly JsonSerializerOptions Json = new() { PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower };
    private const int MaxRequest = 64 * 1024;
    private static readonly object Gate = new();
    private static readonly Leases Leases = new(() => Environment.TickCount64);
    private static readonly Dictionary<string, IControl> Controls = [];
    private static readonly HashSet<string> Allowed = [];

    private static async Task<int> Main(string[] args)
    {
        if (args.Contains("--self-test")) { Leases.Test(); Drives.Test(); return 0; }
        bool admin = new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator);
        bool writable = args.Contains("--control") && admin;
        // The library opens its PawnIO modules once, in Open: a driver
        // installed later is only used after the helper starts again, which a
        // sample's "restart" asks the reader for.
        bool pawnIo = admin && PawnIoInstalled();
        bool arm64 = RuntimeInformation.ProcessArchitecture == Architecture.Arm64;
        var arrival = admin && !pawnIo && !arm64 ? new DriverArrival() : null;
        var computer = CreateComputer(admin, arm64);
        using var windowsCpu = arm64 ? new WindowsCpu() : null;
        int exitCode = 0;
        try
        {
            computer.Open();
            var drives = new Drives(() => computer.IsStorageEnabled = true, Environment.TickCount64);
            drives.Wait(3000);
            // Rate counters need two samples, including for a one-shot CLI read.
            // Wait only on startup, before accepting any control leases.
            if (windowsCpu != null) await Task.Delay(1000);
            using var watchdog = new Timer(_ => { lock (Gate) Leases.Expire(); }, null, 500, 500);
            while (await ReadLineBounded() is { } line)
            {
                long requestId = 0;
                try
                {
                    using var doc = JsonDocument.Parse(line);
                    var root = doc.RootElement;
                    requestId = root.GetProperty("request_id").GetInt64();
                    object? report = null;
                    bool restart = false;
                    lock (Gate)
                    {
                        switch (root.GetProperty("op").GetString())
                        {
                            case "sample": 
                                report = Sample(computer, windowsCpu, drives, writable, admin, pawnIo);
                                restart = arrival?.Ready(PawnIoRegistered(), Leases.Count, Environment.TickCount64) ?? false;
                                break;
                            case "restore_all":
                                if (!Leases.RestoreAll()) throw new InvalidOperationException("Some fan defaults could not be restored");
                                break;
                            case "set":
                                string id = root.GetProperty("channel").GetString() ?? "";
                                if (!writable || !Controls.TryGetValue(id, out var control))
                                    throw new InvalidOperationException("Channel is not available for software control");
                                var percent = root.GetProperty("percent");
                                if (percent.ValueKind == JsonValueKind.Null)
                                {
                                    if (!Leases.RestoreApplied(id)) control.SetDefault();
                                }
                                else
                                {
                                    if (!Allowed.Contains(id)) throw new InvalidOperationException("Cooling channel is no longer available");
                                    float value = percent.GetSingle();
                                    ValidateDuty(value, Math.Max(30, control.MinSoftwareValue), Math.Min(100, control.MaxSoftwareValue));
                                    // Register rollback before entering the device API, including
                                    // the case where it partially writes and then throws.
                                    Leases.Apply(id, control.SetDefault, () => control.SetSoftware(value));
                                }
                                break;
                            default: throw new InvalidOperationException("Unknown hardware request");
                        }
                    }
                    Console.WriteLine(JsonSerializer.Serialize(new { protocol = 2, request_id = requestId, report, restart }, Json));
                }
                catch (Exception e) { Console.WriteLine(JsonSerializer.Serialize(new { protocol = 2, request_id = requestId, error = e.Message }, Json)); }
            }
        }
        catch (Exception e)
        {
            Console.WriteLine(JsonSerializer.Serialize(new { protocol = 2, request_id = 0, error = e.Message }, Json));
            exitCode = 1;
        }
        finally
        {
            lock (Gate)
            {
                if (!Leases.RestoreOnExit()) exitCode = 1;
                computer.Close();
            }
        }
        return exitCode;
    }

    internal static Computer CreateComputer(bool admin, bool arm64) => new()
    {
        // LibreHardwareMonitor 0.9.6 throws in CpuId on Snapdragon during
        // Open(), before it can return any readings from other devices.
        IsCpuEnabled = !arm64,
        IsBatteryEnabled = arm64,
        IsMemoryEnabled = arm64,
        IsGpuEnabled = true,
        // Drives are loaded once this has opened, see Drives.
        IsMotherboardEnabled = admin,
        IsControllerEnabled = admin
    };

    internal static void ValidateDuty(float value, float min, float max)
    {
        if (!float.IsFinite(value) || !float.IsFinite(min) || !float.IsFinite(max) || min < 30 || max > 100 || min > max || value < min || value > max)
            throw new ArgumentOutOfRangeException(nameof(value), "Duty is outside the channel's allowed range");
    }

    internal static float? ReadingValue(HardwareType device, SensorType kind, float? value, bool registers)
    {
        // CPU temperature, power, voltage and clocks come from registers the
        // library reads through PawnIO. Without administrator rights or the
        // driver it reads zeros and reports no error: do not present those
        // as measured values.
        bool requiresAccess = device == HardwareType.Cpu && kind is SensorType.Temperature or SensorType.Power or SensorType.Voltage or SensorType.Clock;
        return (!requiresAccess || registers) && value is { } v && float.IsFinite(v) ? v : null;
    }

    private static bool PawnIoInstalled()
    {
        try { return LibreHardwareMonitor.PawnIo.PawnIo.IsInstalled; }
        catch (Exception) { return false; }
    }

    // The library reads this once, when first asked, and keeps the answer.
    // Read the same value here, by the same rules, to see a later install.
    private static bool PawnIoRegistered()
    {
        foreach (var view in new[] { RegistryView.Registry64, RegistryView.Registry32 })
        {
            try
            {
                using var root = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, view);
                using var key = root.OpenSubKey(@"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO");
                if (Version.TryParse(key?.GetValue("DisplayVersion") as string, out _)) return true;
            }
            catch (Exception) { }
        }
        return false;
    }

    internal static string Notice(bool admin, bool pawnIo) =>
        !admin ? "CPU temperature, power and clocks, motherboard sensors and fan controls need administrator rights: run elevated, or read them through the RustWTM service."
        : !pawnIo ? "CPU temperature, power and clocks and motherboard sensors need the PawnIO driver, which is not installed. Install it from https://pawnio.eu or with winget install namazso.PawnIO, then restart the RustWTM service or Windows."
        : "";

    private static async Task<string?> ReadLineBounded()
    {
        // ReadLineAsync would allocate an unbounded request before checking it.
        var text = new System.Text.StringBuilder();
        char[] one = new char[1];
        while (await Console.In.ReadAsync(one.AsMemory()) != 0)
        {
            if (one[0] == '\n') return text.ToString();
            if (text.Length == MaxRequest) throw new InvalidOperationException("Hardware request too large");
            text.Append(one[0]);
        }
        return null;
    }

    private static Report Sample(Computer computer, WindowsCpu? windowsCpu, Drives drives, bool writable, bool admin, bool pawnIo)
    {
        var readings = new List<Reading>(); var channels = new List<Channel>();
        var errors = new List<string>();
        Allowed.Clear();
        void Visit(IHardware hardware)
        {
            try { hardware.Update(); }
            catch (Exception e) { errors.Add($"{hardware.Name}: {e.Message}"); return; }
            foreach (var sensor in hardware.Sensors)
            {
                string? kind = sensor.SensorType switch {
                    SensorType.Temperature => "temperature", SensorType.Fan => "fan", SensorType.Control => "control",
                    SensorType.Power => "power", SensorType.Voltage => "voltage", SensorType.Clock => "clock", SensorType.Load => "load", _ => null };
                string id = sensor.Identifier.ToString();
                if (kind is not null)
                    readings.Add(new(id, hardware.Name, sensor.Name, kind, ReadingValue(hardware.HardwareType, sensor.SensorType, sensor.Value, pawnIo)));
                if (sensor.Control is { } control)
                {
                    Controls[id] = control;
                    bool pump = sensor.Name.Contains("pump", StringComparison.OrdinalIgnoreCase);
                    float min = Math.Max(30, control.MinSoftwareValue), max = Math.Min(100, control.MaxSoftwareValue);
                    bool valid = float.IsFinite(min) && min <= max && max == 100;
                    bool canWrite = writable && !pump && valid;
                    if (canWrite) Allowed.Add(id);
                    channels.Add(new(id, hardware.Name, sensor.Name, min, max, canWrite,
                        pump ? "Pump software control is disabled" : !valid ? "Invalid provider bounds" : !admin ? "Administrator rights required" : !writable ? "Read-only provider" : ""));
                }
            }
            foreach (var child in hardware.SubHardware) Visit(child);
        }
        foreach (var hardware in computer.Hardware) Visit(hardware);
        string provider = "LibreHardwareMonitor 0.9.6";
        string notice;
        if (windowsCpu != null)
        {
            provider += " + Windows performance counters";
            windowsCpu.Sample(readings);
            notice = WindowsCpu.Notice(readings);
        }
        else notice = Notice(admin, pawnIo);
        if (drives.Problem(Environment.TickCount64) is { } problem) errors.Add(problem);
        if (errors.Count != 0) notice = (notice + " " + string.Join("; ", errors.Take(5))).TrimStart();
        return new(provider, DateTimeOffset.UtcNow.ToUnixTimeMilliseconds(), readings, channels, notice);
    }
}
