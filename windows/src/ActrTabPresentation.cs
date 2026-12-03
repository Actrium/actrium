using System.Globalization;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace Actrium.Windows;

internal interface IActrTabPresentation : IDisposable
{
    Control Content { get; }
    Task AttachAsync(ActrRendererView view, CancellationToken cancellation);
    void SetActive(bool active);
    void RequestFocus();
}

internal sealed class ActrChildWindowPresentation : IActrTabPresentation
{
    private readonly Panel anchor = new() { Dock = DockStyle.Fill };
    private ActrRendererView? view;
    private bool active;
    private bool resizing;
    private bool resizePending;

    public ActrChildWindowPresentation()
    {
        anchor.SizeChanged += SizeChanged;
    }

    public Control Content => anchor;

    public async Task AttachAsync(ActrRendererView rendererView, CancellationToken cancellation)
    {
        var handle = anchor.Handle;
        var parent = unchecked((ulong)handle.ToInt64()).ToString(CultureInfo.InvariantCulture);
        var attached = await rendererView.SendAsync("attach", new { parent, owner = Environment.ProcessId }, cancellation);
        var child = ReadWindow(attached);
        if (GetWindowThreadProcessId(child, out var owner) == 0 || owner != rendererView.ProcessId || GetParent(child) != handle)
            throw new InvalidDataException("The presented ACTR window does not belong to the expected Helper.");
        view = rendererView;
        await SendSizeAsync(cancellation);
    }

    public void SetActive(bool visible)
    {
        if (active == visible)
            return;
        active = visible;
        if (view is { } renderer)
            _ = DispatchAsync(renderer.SendAsync("show", new { visible }));
    }

    public void RequestFocus()
    {
        if (view is { } renderer)
            _ = DispatchAsync(renderer.SendAsync<object>("focus", null));
    }

    private async void SizeChanged(object? sender, EventArgs args)
    {
        resizePending = true;
        if (resizing || view is null)
            return;
        resizing = true;
        try
        {
            while (resizePending && view is not null)
            {
                resizePending = false;
                await SendSizeAsync();
            }
        }
        catch (Exception error) when (error is IOException or OperationCanceledException or InvalidOperationException)
        {
            // The render session also watches for transport failure and handles the tab state.
        }
        finally
        {
            resizing = false;
        }
    }

    private Task SendSizeAsync(CancellationToken cancellation = default) => view is { } renderer
        ? renderer.SendAsync("size", new { width = anchor.ClientSize.Width, height = anchor.ClientSize.Height }, cancellation)
        : Task.CompletedTask;

    private static async Task DispatchAsync(Task command)
    {
        try
        {
            await command.ConfigureAwait(false);
        }
        catch (Exception error) when (error is IOException or OperationCanceledException or InvalidOperationException)
        {
            // Best-effort geometry and focus messages end when the render session closes.
        }
    }

    private static IntPtr ReadWindow(JsonElement message)
    {
        if (!ulong.TryParse(message.GetProperty("hwnd").GetString(), NumberStyles.None, CultureInfo.InvariantCulture, out var raw)
            || raw == 0)
            throw new InvalidDataException("The ACTR renderer returned an invalid HWND.");
        return new IntPtr(unchecked((long)raw));
    }

    public void Dispose()
    {
        view = null;
        anchor.SizeChanged -= SizeChanged;
        anchor.Dispose();
    }

    [DllImport("user32")]
    private static extern uint GetWindowThreadProcessId(IntPtr window, out uint processId);

    [DllImport("user32")]
    private static extern IntPtr GetParent(IntPtr window);
}
