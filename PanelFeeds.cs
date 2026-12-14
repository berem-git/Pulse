using System.Text.Json;
using Windows.Media.Control;
using Windows.Networking.Connectivity;
using Windows.Storage.Streams;
using MediaSession = Windows.Media.Control.GlobalSystemMediaTransportControlsSession;

static class PanelFeeds
{
    static readonly HttpClient Client = new() { Timeout = TimeSpan.FromSeconds(10) };
    static readonly TimeSpan Refresh = TimeSpan.FromMinutes(30);
    static readonly int[] RetrySeconds = [5, 15, 60, 180, 300];
    record Reading(string City, double Latitude, double Longitude, DateTimeOffset Time, Sky Sky)
    {
        public string Label => $"{Sky.Temperature:0}° · {Sky.Condition}|{City}";
    }

    static Reading? LoadReading(string path, string city)
    {
        try
        {
            if (!File.Exists(path) || new FileInfo(path).Length > 4096) return null;
            var saved = JsonSerializer.Deserialize<Reading>(File.ReadAllText(path));
            return saved?.Sky != null && city.Equals(saved.City, StringComparison.OrdinalIgnoreCase)
                && saved.Time <= DateTimeOffset.UtcNow && Math.Abs(saved.Latitude) <= 90
                && Math.Abs(saved.Longitude) <= 180 && Math.Abs((long)saved.Sky.Offset) <= 50400 ? saved : null;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or JsonException) { return null; }
    }

    static void SaveReading(string path, Reading value)
    {
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            File.WriteAllText(path + ".tmp", JsonSerializer.Serialize(value));
            File.Move(path + ".tmp", path, true);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
    }

    static bool InternetAvailable()
    {
        try
        {
            return NetworkInformation.GetInternetConnectionProfile()?.GetNetworkConnectivityLevel()
                == NetworkConnectivityLevel.InternetAccess;
        }
        catch (System.Runtime.InteropServices.COMException) { return false; }
    }

    public static async Task Weather(string city, Action<string, Sky?> publish, CancellationToken token)
    {
        var changed = new SemaphoreSlim(0, 1);
        void Wake(object sender)
        {
            try { changed.Release(); } catch (SemaphoreFullException) { }
        }
        NetworkInformation.NetworkStatusChanged += Wake;
        try
        {
            await WatchWeather(city.Trim(), publish, token, Client, Path.Combine(Environment.GetFolderPath(
                Environment.SpecialFolder.LocalApplicationData), "Pulse", "weather.json"), InternetAvailable, changed);
        }
        finally { NetworkInformation.NetworkStatusChanged -= Wake; }
    }

    internal static async Task WatchWeather(string city, Action<string, Sky?> publish, CancellationToken token,
        HttpClient http, string path, Func<bool> online, SemaphoreSlim changed)
    {
        token.ThrowIfCancellationRequested();
        var last = LoadReading(path, city);
        double? lat = last?.Latitude, lon = last?.Longitude;
        void ShowCached(string fallback)
        {
            if (last != null && DateTimeOffset.UtcNow - last.Time < TimeSpan.FromHours(2))
                publish(last.Label + " · " + last.Time.LocalDateTime.ToString("HH:mm"), last.Sky);
            else publish("—|" + fallback, null);
        }
        var due = DateTimeOffset.MinValue;
        if (last != null && last.Time + Refresh > DateTimeOffset.UtcNow)
        {
            publish(last.Label, last.Sky);
            due = last.Time + Refresh;
        }
        else if (last != null) ShowCached("Загрузка…");
        int failures = 0;
        while (!token.IsCancellationRequested)
        {
            if (!online())
            {
                failures = 0;
                due = DateTimeOffset.MinValue;
                ShowCached("Нет сети");
                // Windows can report the same offline state more than once.
                // Keep the cached frame until an event actually restores internet access.
                do { await changed.WaitAsync(token); } while (!online());
                continue;
            }
            var remaining = due - DateTimeOffset.UtcNow;
            if (remaining > TimeSpan.Zero)
            {
                await changed.WaitAsync(remaining > Refresh ? Refresh : remaining, token);
                continue;
            }
            TimeSpan wait;
            try
            {
                if (lat == null || lon == null)
                {
                    using var geo = JsonDocument.Parse(await http.GetStringAsync("https://geocoding-api.open-meteo.com/v1/search?count=1&language=ru&name=" + Uri.EscapeDataString(city), token));
                    if (!geo.RootElement.TryGetProperty("results", out var places) || places.GetArrayLength() == 0)
                    {
                        publish("—|Город не найден", null);
                        due = DateTimeOffset.UtcNow + Refresh;
                        continue;
                    }
                    lat = places[0].GetProperty("latitude").GetDouble();
                    lon = places[0].GetProperty("longitude").GetDouble();
                    if (!online()) continue;
                }
                var url = FormattableString.Invariant($"https://api.open-meteo.com/v1/forecast?timezone=auto&current=temperature_2m,weather_code&latitude={lat}&longitude={lon}");
                using var json = JsonDocument.Parse(await http.GetStringAsync(url, token));
                var current = json.RootElement.GetProperty("current");
                var sky = current.GetProperty("weather_code").GetInt32() switch
                {
                    0 => "Ясно", <= 3 => "Облачно", <= 48 => "Туман", >= 95 => "Гроза",
                    >= 71 and <= 77 or 85 or 86 => "Снег", _ => "Дождь"
                };
                var temp = current.GetProperty("temperature_2m").GetDouble();
                token.ThrowIfCancellationRequested();
                last = new(city, lat.Value, lon.Value, DateTimeOffset.UtcNow, new Sky(sky, temp, json.RootElement.GetProperty("utc_offset_seconds").GetInt32()));
                SaveReading(path, last);
                publish(last.Label, last.Sky);
                failures = 0;
                wait = Refresh;
            }
            catch (OperationCanceledException) when (token.IsCancellationRequested) { return; }
            catch (Exception e) when (e is HttpRequestException or OperationCanceledException or JsonException
                or KeyNotFoundException or InvalidOperationException or FormatException or IOException)
            {
                ShowCached("Повтор запроса…");
                wait = e is HttpRequestException { StatusCode: System.Net.HttpStatusCode.TooManyRequests }
                    ? TimeSpan.FromMinutes(5) : TimeSpan.FromSeconds(RetrySeconds[Math.Min(failures++, RetrySeconds.Length-1)]);
            }
            due = DateTimeOffset.UtcNow + wait;
        }
    }

    public static async Task Music(Action<Func<PanelData,PanelData>> update, CancellationToken token)
    {
        var manager = await GlobalSystemMediaTransportControlsSessionManager.RequestAsync().AsTask(token);
        MediaSession? session = null;
        var changed = new SemaphoreSlim(0, 1);
        void Wake() { try { changed.Release(); } catch (SemaphoreFullException) { } }
        void Active(GlobalSystemMediaTransportControlsSessionManager _, CurrentSessionChangedEventArgs e) => Wake();
        void Metadata(MediaSession _, MediaPropertiesChangedEventArgs e) => Wake();
        void Playback(MediaSession _, PlaybackInfoChangedEventArgs e) => Wake();
        void Timeline(MediaSession _, TimelinePropertiesChangedEventArgs e) => Wake();
        void HideMusic() => update(d => d with
        {
            Track = null, Artist = null, Art = null, Position = 0, Duration = 0, PlayingSince = 0
        });
        void Detach()
        {
            if (session == null) return;
            session.MediaPropertiesChanged -= Metadata;
            session.PlaybackInfoChanged -= Playback;
            session.TimelinePropertiesChanged -= Timeline;
        }
        manager.CurrentSessionChanged += Active;
        byte[]? art = null;
        string? key = null;
        try
        {
            Wake();
            while (true)
            {
                await changed.WaitAsync(token);
                await Task.Delay(180, token);
                var next = manager.GetCurrentSession();
                if (!ReferenceEquals(next, session))
                {
                    Detach();
                    session = next;
                    if (session != null)
                    {
                        session.MediaPropertiesChanged += Metadata;
                        session.PlaybackInfoChanged += Playback;
                        session.TimelinePropertiesChanged += Timeline;
                    }
                }
                if (session == null)
                {
                    HideMusic();
                    continue;
                }
                try
                {
                    if (session.GetPlaybackInfo()?.PlaybackStatus != GlobalSystemMediaTransportControlsSessionPlaybackStatus.Playing)
                    {
                        HideMusic();
                        continue;
                    }
                    var props = await session.TryGetMediaPropertiesAsync().AsTask(token);
                    string title = props.Title, artist = props.Artist;
                    if (string.IsNullOrWhiteSpace(title))
                    {
                        HideMusic();
                        continue;
                    }
                    string id = title + "|" + artist;
                    if (key != id || art == null && props.Thumbnail != null)
                    {
                        key = id; art = null;
                        try
                        {
                            if (props.Thumbnail != null)
                            {
                                using var data = await props.Thumbnail.OpenReadAsync().AsTask(token);
                                if (data.Size is > 0 and <= 8000000)
                                {
                                    using var stream = data.AsStreamForRead();
                                    using var source = Image.FromStream(stream);
                                    using var cover = new Bitmap(source, 96, 96);
                                    using var result = new MemoryStream();
                                    cover.Save(result, System.Drawing.Imaging.ImageFormat.Jpeg);
                                    art = result.ToArray();
                                }
                            }
                        }
                        catch when (!token.IsCancellationRequested) { }
                    }
                    var info = session.GetTimelineProperties();
                    long position = (long)(info.Position - info.StartTime).TotalMilliseconds;
                    long duration = (long)(info.EndTime - info.StartTime).TotalMilliseconds;
                    if (info.LastUpdatedTime.Year > 2000) position += (long)(DateTimeOffset.Now - info.LastUpdatedTime).TotalMilliseconds;
                    long since = Environment.TickCount64;
                    var coverArt = art;
                    update(d => d with { Track = title, Artist = artist, Art = coverArt, Position = position, Duration = duration, PlayingSince = since });
                }
                catch when (!token.IsCancellationRequested) { HideMusic(); }
            }
        }
        finally { manager.CurrentSessionChanged -= Active; Detach(); }
    }
}
