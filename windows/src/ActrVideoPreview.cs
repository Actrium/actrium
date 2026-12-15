// The WPF SDK removes these two WinForms implicit imports from the project.
global using System.IO;
global using System.Net.Http;
using Microsoft.Win32.SafeHandles;
using System.Windows.Forms.Integration;
using System.Windows.Threading;
using Wpf = System.Windows;
using Controls = System.Windows.Controls;
using Media = System.Windows.Media;

namespace Actrium.Windows;

internal sealed class ActrVideoPreview : IDisposable
{
    private readonly Control surface;
    private readonly double top;
    private readonly SafeFileHandle guard;
    private readonly ElementHost host = new();
    private readonly Controls.MediaElement media = new()
    {
        LoadedBehavior = Controls.MediaState.Manual,
        UnloadedBehavior = Controls.MediaState.Manual,
        ScrubbingEnabled = true,
        Stretch = Media.Stretch.Uniform,
    };
    private readonly Controls.Button play = new() { Content = "Play", IsEnabled = false };
    private readonly Controls.Button expand = new() { Content = "Full screen" };
    private readonly Controls.Slider position = new() { Minimum = 0, IsEnabled = false, IsMoveToPointEnabled = true };
    private readonly Controls.TextBlock time = new() { Foreground = Media.Brushes.White };
    private readonly DispatcherTimer timer = new() { Interval = TimeSpan.FromMilliseconds(250) };
    private Form? fullScreen;
    private bool playing;
    private bool seeking;
    private bool disposed;

    internal Guid FileId { get; }
    internal int Session { get; }

    internal static ActrVideoPreview Open(Control surface, Guid id, int session, double top, ActrFileReferences.Lease file)
    {
        var guard = file.LockPreviewPath(out var path);
        ActrVideoPreview? viewer = null;
        try
        {
            viewer = new ActrVideoPreview(surface, id, session, top, guard);
            viewer.Mount(path);
            return viewer;
        }
        catch
        {
            if (viewer == null) guard.Dispose();
            else viewer.Dispose();
            throw;
        }
    }

    private ActrVideoPreview(Control surface, Guid id, int session, double top, SafeFileHandle guard)
    {
        this.surface = surface;
        this.top = top;
        this.guard = guard;
        FileId = id;
        Session = session;
    }

    private void Mount(string path)
    {
        var root = new Controls.DockPanel { Background = Media.Brushes.Black };
        var bar = new Controls.DockPanel { LastChildFill = true, Margin = new Wpf.Thickness(10) };
        play.Click += (_, _) => TogglePlayback();
        expand.Click += (_, _) => ToggleFullScreen();
        time.Margin = new Wpf.Thickness(10, 0, 10, 0);
        time.VerticalAlignment = Wpf.VerticalAlignment.Center;
        position.VerticalAlignment = Wpf.VerticalAlignment.Center;
        position.PreviewMouseLeftButtonDown += (_, _) => seeking = true;
        position.PreviewMouseLeftButtonUp += (_, _) => Seek();
        position.LostMouseCapture += (_, _) => Seek();
        position.PreviewKeyUp += (_, _) => { if (position.IsEnabled) media.Position = TimeSpan.FromSeconds(position.Value); };
        Controls.DockPanel.SetDock(expand, Controls.Dock.Right);
        bar.Children.Add(play);
        bar.Children.Add(expand);
        bar.Children.Add(time);
        bar.Children.Add(position);
        Controls.DockPanel.SetDock(bar, Controls.Dock.Bottom);
        root.Children.Add(bar);
        root.Children.Add(media);
        host.Child = root;
        surface.Controls.Add(host);
        surface.SizeChanged += Resize;
        surface.DpiChangedAfterParent += Resize;
        Resize(null, EventArgs.Empty);
        host.BringToFront();
        timer.Tick += (_, _) => UpdatePosition();
        media.MediaOpened += (_, _) => Opened();
        media.MediaFailed += (_, _) => Failed();
        media.MediaEnded += (_, _) => { Pause(); media.Position = TimeSpan.Zero; UpdatePosition(); };
        media.Source = new Uri(path, UriKind.Absolute);
        media.Pause();
    }

    private void Resize(object? sender, EventArgs args)
    {
        if (fullScreen != null || disposed) return;
        int y = (int)Math.Ceiling(top * surface.DeviceDpi / 96);
        host.SetBounds(0, y, surface.ClientSize.Width, Math.Max(0, surface.ClientSize.Height - y));
    }

    private void Opened()
    {
        if (disposed) return;
        if (!media.HasVideo || !media.NaturalDuration.HasTimeSpan) { Failed(); return; }
        position.Maximum = media.NaturalDuration.TimeSpan.TotalSeconds;
        play.IsEnabled = position.IsEnabled = true;
        UpdatePosition();
    }

    private void Failed()
    {
        if (disposed) return;
        timer.Stop();
        playing = false;
        play.IsEnabled = position.IsEnabled = expand.IsEnabled = false;
        time.Text = "Cannot play this video. Try Open in…";
        fullScreen?.Close();
    }

    private void Seek()
    {
        if (!seeking) return;
        seeking = false;
        if (position.IsEnabled) media.Position = TimeSpan.FromSeconds(position.Value);
        UpdatePosition();
    }

    private void UpdatePosition()
    {
        if (disposed || seeking || !position.IsEnabled || !media.NaturalDuration.HasTimeSpan) return;
        position.Value = media.Position.TotalSeconds;
        time.Text = media.Position.ToString(@"hh\:mm\:ss") + " / " + media.NaturalDuration.TimeSpan.ToString(@"hh\:mm\:ss");
    }

    private void TogglePlayback()
    {
        if (playing) { Pause(); return; }
        media.Play();
        playing = true;
        play.Content = "Pause";
        timer.Start();
    }

    internal void Pause()
    {
        if (!playing) return;
        timer.Stop();
        playing = false;
        media.Pause();
        play.Content = "Play";
    }

    private void ToggleFullScreen()
    {
        if (fullScreen != null) { fullScreen.Close(); return; }
        var form = new Form
        {
            FormBorderStyle = FormBorderStyle.None, StartPosition = FormStartPosition.Manual,
            Bounds = Screen.FromControl(surface).Bounds, KeyPreview = true, ShowInTaskbar = false,
        };
        fullScreen = form;
        expand.Content = "Exit full screen";
        host.Dock = DockStyle.Fill;
        form.Controls.Add(host);
        form.KeyDown += (_, key) => { if (key.KeyCode == Keys.Escape) form.Close(); };
        form.FormClosing += (_, _) =>
        {
            fullScreen = null;
            if (disposed) return;
            expand.Content = "Full screen";
            host.Dock = DockStyle.None;
            surface.Controls.Add(host);
            Resize(null, EventArgs.Empty);
            host.BringToFront();
        };
        form.Show(surface.FindForm());
    }

    public void Dispose()
    {
        if (disposed) return;
        disposed = true;
        timer.Stop();
        try
        {
            media.Close();
            fullScreen?.Close();
            host.Dispose();
        }
        finally { guard.Dispose(); }
    }
}
