using System.Diagnostics;
using System.Text.Json;

sealed partial class MainForm
{
    DiskIndex? diskIndex;
    CancellationTokenSource? diskScan, diskQuery;
    string[] diskRoots = [];

    void ReleaseDiskIndex()
    {
        diskScan?.Cancel();
        diskQuery?.Cancel();
        diskScan = diskQuery = null;
        diskIndex = null;
    }

    void SendVolumes()
    {
        var drives = new List<(string Path, long Size, long Free)>();
        foreach (var drive in DriveInfo.GetDrives())
        {
            try
            {
                if (drive.DriveType is DriveType.Fixed or DriveType.Removable && drive.IsReady)
                    drives.Add((drive.Name, drive.TotalSize, drive.TotalFreeSpace));
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
        }
        diskRoots = drives.Select(d => d.Path).ToArray();
        Send(new { type = "volumes", drives = drives.Select(d => new { d.Path, d.Size, d.Free }) });
    }

    void ChooseDisk(string? drive)
    {
        if (diskScan != null) return;
        if (drive is null)
        {
            using var picker = new FolderBrowserDialog { Description = "Выберите папку для анализа", UseDescriptionForTitle = true, ShowNewFolderButton = false };
            if (picker.ShowDialog(this) != DialogResult.OK) return;
            drive = picker.SelectedPath;
        }
        else if (!diskRoots.Contains(drive)) throw new ArgumentException("Обновите список дисков.");
        _ = ScanDisk(drive);
    }

    async Task ScanDisk(string path)
    {
        ReleaseDiskIndex();
        using var source = diskScan = new CancellationTokenSource();
        Send(new { type = "diskStart", path });
        var progress = new Progress<DiskIndex.Progress>(p =>
        {
            if (diskScan == source && !source.IsCancellationRequested) Send(new { type = "diskProgress", progress = p });
        });
        try
        {
            var watch = Stopwatch.StartNew();
            var result = await Task.Run(() => DiskIndex.Scan(path, source.Token, ((IProgress<DiskIndex.Progress>)progress).Report));
            source.Token.ThrowIfCancellationRequested();
            diskIndex = result;
            Send(new { type = "diskReady", result.Files, result.Folders, result.Bytes, result.Skipped, seconds = watch.Elapsed.TotalSeconds });
        }
        catch (Exception e)
        {
            if (source == diskScan) Send(new { type = "diskEnd", message = e is OperationCanceledException ? "Сканирование остановлено" : e.Message });
        }
        finally { if (diskScan == source) diskScan = null; }
    }

    async Task QueryDisk(JsonElement m)
    {
        if (diskIndex is not { } index) return;
        diskQuery?.Cancel();
        using var source = diskQuery = new CancellationTokenSource();
        try
        {
            var result = await Task.Run(() => index.Query(m.GetProperty("folder").GetInt32(),
                m.GetProperty("mode").GetString()!, m.GetProperty("text").GetString()!,
                m.GetProperty("extension").GetString(), m.GetProperty("sort").GetString()!,
                m.GetProperty("page").GetInt32(), source.Token));
            if (diskQuery == source) Send(new { type = "diskResult", result });
        }
        catch (OperationCanceledException) { }
        catch (Exception e) { if (diskQuery == source) Toast(e.Message, true); }
        finally { if (diskQuery == source) diskQuery = null; }
    }

    void RevealDiskItem(int id)
    {
        if (diskIndex is null) return;
        string path = diskIndex.FullPath(id);
        if (!Path.Exists(path)) throw new FileNotFoundException("Объект перемещён или удалён.");
        Process.Start(new ProcessStartInfo(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "explorer.exe"),
            $"/select,\"{path}\"") { UseShellExecute = false })?.Dispose();
    }
}
