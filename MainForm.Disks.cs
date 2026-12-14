using System.Diagnostics;
using System.Text.Json;

sealed partial class MainForm
{
    DiskIndex? diskIndex;
    CancellationTokenSource? diskScan, diskQuery;
    string[] diskRoots = [];

    CancellationTokenSource? copySearch;
    async Task SearchCopies(long minimum)
    {
        if (diskIndex is not { } index || copySearch != null) return;
        using var source = copySearch = new CancellationTokenSource();
        IProgress<int> progress = new Progress<int>(n =>
        {
            if (source == copySearch) Send(new { type = "copyProgress", n });
        });
        try
        {
            int skipped = await Task.Run(() =>
            {
                lock (index) return index.FindCopies(minimum, source.Token, progress.Report);
            });
            if (diskIndex == index) Send(new { type = "copies", result = index.Copies(0), skipped });
        }
        catch (Exception e)
        {
            if (diskIndex == index) Send(new { type = "copyError", message = e is OperationCanceledException ? "Поиск остановлен" : e.Message });
        }
        finally { if (copySearch == source) copySearch = null; }
    }

    void ReleaseDiskIndex()
    {
        copySearch?.Cancel(); copySearch = null;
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

    string? pickedFolder;
    void PickDiskFolder()
    {
        if (diskScan != null) return;
        using var picker = new FolderBrowserDialog { Description = "Выберите папку для анализа", UseDescriptionForTitle = true, ShowNewFolderButton = false };
        if (picker.ShowDialog(this) != DialogResult.OK) return;
        pickedFolder = picker.SelectedPath;
        Send(new { type = "diskSelected", path = pickedFolder });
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
            var result = await Task.Run(() =>
            {
                lock (index) return index.Query(m.GetProperty("folder").GetInt32(),
                m.GetProperty("mode").GetString()!, m.GetProperty("text").GetString()!,
                m.GetProperty("extension").GetString(), m.GetProperty("sort").GetString()!,
                m.GetProperty("page").GetInt32(), source.Token);
            });
            if (diskQuery == source) Send(new { type = "diskResult", result });
        }
        catch (OperationCanceledException) { }
        catch (Exception e) { if (diskQuery == source) Toast(e.Message, true); }
        finally { if (diskQuery == source) diskQuery = null; }
    }

    async Task EditDiskItem(JsonElement m)
    {
        if (diskIndex is not { } index) return;
        diskQuery?.Cancel();
        diskQuery = null;
        try
        {
            int id = m.GetProperty("id").GetInt32();
            string path = m.GetProperty("path").GetString()!;
            string action = m.GetProperty("action").GetString()!;
            if (action is "recycle" or "copyRecycle")
            {
                index.CheckedPath(id, path);
                string question = Directory.Exists(path) ? "Переместить папку со всем содержимым в корзину?" : "Переместить файл в корзину?";
                if (MessageBox.Show(this, $"{question}\n\n{path}",
                    "Pulse · Удаление", MessageBoxButtons.YesNo, MessageBoxIcon.Warning, MessageBoxDefaultButton.Button2) != DialogResult.Yes)
                    return;
                if (diskIndex != index) return;
                if (action == "copyRecycle") await Task.Run(() => index.VerifyCopy(id, path));
                if (diskIndex != index) return;
                await DiskRecycle.Run(index.CheckedPath(id, path), Handle);
                await Task.Run(() => { lock (index) { index.Remove(id); index.ForgetCopy(id); } });
            }
            else if (action == "rename")
            {
                string name = m.GetProperty("name").GetString()!;
                await Task.Run(() => { lock (index) index.Rename(id, path, name); });
            }
            else throw new ArgumentException("Неизвестная команда.");
            if (diskIndex == index) Toast(action == "rename" ? "Имя изменено" : "Объект удалён");
        }
        catch (OperationCanceledException) { }
        catch (Exception e) { if (diskIndex == index) Toast(e.Message, true); }
        finally
        {
            if (diskIndex == index)
                Send(new { type = "diskEdited", index.Bytes, index.Files, index.Folders });
        }
    }

    void RevealDiskItem(int id)
    {
        if (diskIndex is null) return;
        string path = diskIndex.FullPath(id);
        if (!Path.Exists(path)) throw new FileNotFoundException("Объект перемещён или удалён.");
        Process.Start(new ProcessStartInfo(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "explorer.exe"),
            $"/select,\"{path}\"")
        { UseShellExecute = false })?.Dispose();
    }
}
