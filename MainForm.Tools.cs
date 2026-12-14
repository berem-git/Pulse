using System.Text.Json;

sealed partial class MainForm
{
    List<Cleanup.Candidate> candidates = [];
    CancellationTokenSource? cleaning;
    bool removingFiles;

    async Task ReadTools(string type)
    {
        var view = web;
        try
        {
            object data = await Task.Run<object>(() => type switch
            {
                "systemInfo" => PcInfo.SystemCards(),
                "health" => PcInfo.Drives(),
                "startups" => StartupItems.List(),
                _ => throw new ArgumentException()
            });
            if (view == web) Send(new { type, data });
        }
        catch (Exception e) { if (view == web) Send(new { type, error = e.Message }); }
    }

    async Task AnalyzeCleanup(int days, bool oldCacheOnly)
    {
        if (cleaning != null || removingFiles) return;
        using var source = cleaning = new CancellationTokenSource();
        candidates = [];
        try
        {
            var list = await Task.Run(() => Cleanup.Find(source.Token, days, oldCacheOnly));
            source.Token.ThrowIfCancellationRequested();
            candidates = list;
            SendCleanup();
        }
        catch (Exception e)
        {
            if (cleaning == source) Send(new { type = "cleanup", error = e is OperationCanceledException ? "Анализ остановлен" : e.Message });
        }
        finally { if (cleaning == source) cleaning = null; }
    }

    void SendCleanup() => Send(new
    {
        type = "cleanup",
        data = candidates.GroupBy(c => c.Category)
        .Select(g => new { category = g.Key, bytes = g.Sum(x => x.Bytes), count = g.Count() })
    });

    async Task CleanSelected(string[] categories)
    {
        if (removingFiles || cleaning != null) return;
        var selected = candidates.Where(c => categories.Contains(c.Category)).ToList();
        if (selected.Count == 0) return;
        var view = web;
        removingFiles = true;
        try
        {
            if (MessageBox.Show(this, $"Переместить в корзину {selected.Count:N0} файлов ({selected.Sum(c => c.Bytes) / 1048576d:N1} МБ)?\n\n" + string.Join("\n", categories),
                "Pulse · Очистка", MessageBoxButtons.YesNo, MessageBoxIcon.Warning, MessageBoxDefaultButton.Button2) != DialogResult.Yes) return;
            var owner = Handle;
            foreach (var batch in selected.Chunk(100))
            {
                var paths = await Task.Run(() => batch.Where(c => c.Unchanged()).Select(c => c.Path).ToArray());
                if (view != web) break;
                if (paths.Length > 0) await DiskRecycle.Run(paths, owner);
            }
        }
        catch (OperationCanceledException) { }
        catch (Exception e) { Toast(e.Message, true); }
        finally
        {
            var before = candidates;
            var left = await Task.Run(() => before.Where(c => c.Unchanged()).ToList());
            removingFiles = false;
            if (view == web)
            {
                candidates = left;
                SendCleanup();
                SendVolumes();
            }
        }
    }
}
