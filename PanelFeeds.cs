using System.Text.Json;
using Windows.Media.Control;
using Windows.Storage.Streams;
using MediaSession = Windows.Media.Control.GlobalSystemMediaTransportControlsSession;

static class PanelFeeds
{
    static readonly HttpClient Client = new() { Timeout = TimeSpan.FromSeconds(12) };

    public static async Task Weather(string city, Action<string> publish, CancellationToken token)
    {
        string? forecast = null;
        while (!token.IsCancellationRequested)
        {
            try
            {
                if (forecast == null)
                {
                    using var geo = JsonDocument.Parse(await Client.GetStringAsync("https://geocoding-api.open-meteo.com/v1/search?count=1&language=ru&name=" + Uri.EscapeDataString(city), token));
                    var place = geo.RootElement.GetProperty("results")[0];
                    forecast = "https://api.open-meteo.com/v1/forecast?current=temperature_2m,weather_code&latitude=" +
                        place.GetProperty("latitude").GetRawText() + "&longitude=" + place.GetProperty("longitude").GetRawText();
                }
                using var json = JsonDocument.Parse(await Client.GetStringAsync(forecast, token));
                var current = json.RootElement.GetProperty("current");
                var sky = current.GetProperty("weather_code").GetInt32() switch
                {
                    0 => "Ясно", <= 3 => "Облачно", <= 48 => "Туман", >= 95 => "Гроза",
                    >= 71 and <= 77 or 85 or 86 => "Снег", _ => "Дождь"
                };
                publish($"{current.GetProperty("temperature_2m").GetDouble():0}° · {sky}|{city}");
            }
            catch (OperationCanceledException) when (token.IsCancellationRequested) { return; }
            catch { publish("—|Нет данных"); }
            await Task.Delay(TimeSpan.FromMinutes(30), token);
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
                    update(d => d with { Track = null, Artist = null, Art = null, Duration = 0, PlayingSince = 0 });
                    continue;
                }
                try
                {
                    var props = await session.TryGetMediaPropertiesAsync().AsTask(token);
                    string title = props.Title, artist = props.Artist;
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
                    bool playing = session.GetPlaybackInfo().PlaybackStatus == GlobalSystemMediaTransportControlsSessionPlaybackStatus.Playing;
                    long position = (long)(info.Position - info.StartTime).TotalMilliseconds;
                    long duration = (long)(info.EndTime - info.StartTime).TotalMilliseconds;
                    if (playing && info.LastUpdatedTime.Year > 2000) position += (long)(DateTimeOffset.Now - info.LastUpdatedTime).TotalMilliseconds;
                    long since = playing ? Environment.TickCount64 : 0;
                    var coverArt = art;
                    update(d => d with { Track = title, Artist = artist, Art = coverArt, Position = position, Duration = duration, PlayingSince = since });
                }
                catch when (!token.IsCancellationRequested) { /* session closed while reading */ }
            }
        }
        finally { manager.CurrentSessionChanged -= Active; Detach(); }
    }
}
