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

internal partial class ActrVideoSurface : Controls.UserControl
{
    internal ActrVideoSurface() => InitializeComponent();
}

internal sealed class ActrVideoPreview : IDisposable
{
    private readonly Control surface;
    private readonly double top;
    private readonly SafeFileHandle guard;
    private readonly ElementHost host = new();
    private readonly ActrVideoSurface view = new();
    private Controls.MediaElement media => view.Player;
    private Controls.Button play => view.PlayButton;
    private Controls.Button expand => view.ExpandButton;
    private Controls.Slider position => view.PositionSlider;
    private readonly DispatcherTimer hideTimer = new() { Interval = TimeSpan.FromSeconds(3) };

    private static readonly Media.Geometry PlayShape = Shape("M 4,2 L 20,12 L 4,22 Z");
    private static readonly Media.Geometry PauseShape = Shape("M 4,2 H 10 V 22 H 4 Z M 14,2 H 20 V 22 H 14 Z");
    private static readonly Media.Geometry EnterShape = Shape("M 9,3 H 3 V 9 M 15,3 H 21 V 9 M 3,15 V 21 H 9 M 15,21 H 21 V 15");
    private static readonly Media.Geometry ExitShape = Shape("M 3,9 H 9 V 3 M 15,3 V 9 H 21 M 3,15 H 9 V 21 M 15,21 V 15 H 21");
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
        SetIcon(play, view.PlayIcon, PlayShape, "Play");
        SetIcon(expand, view.ExpandIcon, EnterShape, "Full screen");
        play.Click += (_, _) => TogglePlayback();
        expand.Click += (_, _) => ToggleFullScreen();
        view.PreviewMouseMove += (_, e) =>
        {
            if (seeking && e.LeftButton == Wpf.Input.MouseButtonState.Released) Seek();
            ShowControls();
        };
        view.PreviewKeyDown += (_, _) => ShowControls();
        view.GotKeyboardFocus += (_, _) => ShowControls();
        hideTimer.Tick += (_, _) => HideControls();
        position.ValueChanged += (_, _) => view.Elapsed.Text = FormatTime(TimeSpan.FromSeconds(position.Value));
        position.PreviewMouseLeftButtonDown += (_, _) => seeking = true;
        position.PreviewMouseLeftButtonUp += (_, _) => Seek();
        position.LostMouseCapture += (_, _) => Seek();
        position.PreviewKeyUp += (_, _) => { if (position.IsEnabled) media.Position = TimeSpan.FromSeconds(position.Value); };
        host.Child = view;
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

    private static Media.Geometry Shape(string path)
    {
        var geometry = Media.Geometry.Parse(path);
        geometry.Freeze();
        return geometry;
    }

    private static void SetIcon(Controls.Button button, Wpf.Shapes.Path icon, Media.Geometry geometry, string label)
    {
        icon.Data = geometry;
        button.ToolTip = label;
        Wpf.Automation.AutomationProperties.SetName(button, label);
    }

    private static string FormatTime(TimeSpan value)
    {
        string minutes = value.ToString(@"mm\:ss");
        return value.TotalHours < 1 ? minutes : $"{(int)value.TotalHours:00}:{minutes}";
    }

    private void ShowControls()
    {
        if (disposed) return;
        hideTimer.Stop();
        view.ControlBar.Opacity = 1;
        view.ControlBar.IsHitTestVisible = true;
        if (playing) hideTimer.Start();
    }

    private void HideControls()
    {
        if (seeking || view.ControlBar.IsMouseCaptureWithin) return;
        hideTimer.Stop();
        if (!playing || disposed) return;
        view.ControlBar.Opacity = 0;
        view.ControlBar.IsHitTestVisible = false;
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
        view.Duration.Text = FormatTime(media.NaturalDuration.TimeSpan);
        play.IsEnabled = position.IsEnabled = true;
        UpdatePosition();
    }

    private void Failed()
    {
        if (disposed) return;
        timer.Stop();
        playing = false;
        play.IsEnabled = position.IsEnabled = expand.IsEnabled = false;
        hideTimer.Stop();
        view.ControlBar.Visibility = Wpf.Visibility.Collapsed;
        view.ErrorMessage.Visibility = Wpf.Visibility.Visible;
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
    }

    private void TogglePlayback()
    {
        if (playing) { Pause(); return; }
        media.Play();
        playing = true;
        SetIcon(play, view.PlayIcon, PauseShape, "Pause");
        ShowControls();
        timer.Start();
    }

    internal void Pause()
    {
        if (!playing) return;
        timer.Stop();
        playing = false;
        media.Pause();
        SetIcon(play, view.PlayIcon, PlayShape, "Play");
        ShowControls();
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
        SetIcon(expand, view.ExpandIcon, ExitShape, "Exit full screen");
        ShowControls();
        host.Dock = DockStyle.Fill;
        form.Controls.Add(host);
        form.KeyDown += (_, key) => { if (key.KeyCode == Keys.Escape) form.Close(); };
        form.FormClosing += (_, _) =>
        {
            fullScreen = null;
            if (disposed) return;
            SetIcon(expand, view.ExpandIcon, EnterShape, "Full screen");
            ShowControls();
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
        hideTimer.Stop();
        try
        {
            media.Close();
            fullScreen?.Close();
            host.Dispose();
        }
        finally { guard.Dispose(); }
    }
}
