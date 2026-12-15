using global::Windows.Data.Pdf;
using global::Windows.Graphics.Imaging;
using global::Windows.Storage.Streams;

namespace Actrium.Windows;

internal static class ActrPdfPage
{
    public static async Task<object> RenderAsync(ActrFileReferences.Lease file, int index, CancellationToken token)
    {
        if (!ActrFileReferences.IsPdfDocument(file.Name) || index is < 0 or >= 100_000)
            throw new InvalidDataException("Invalid PDF preview request.");
        file.CheckUnchanged();
        using var source = file.OpenReadStream(token);
        using var input = source.AsRandomAccessStream();
        var pdf = await PdfDocument.LoadFromStreamAsync(input).AsTask(token).ConfigureAwait(false);
        if (pdf.PageCount > 100_000 || index >= pdf.PageCount)
            throw new InvalidDataException("Invalid PDF page.");
        using var page = pdf.GetPage((uint)index);
        var ratio = (double)page.Size.Height / page.Size.Width;
        if (!double.IsFinite(ratio) || ratio <= 0)
            throw new InvalidDataException("Invalid PDF dimensions.");
        double pixels = Math.Min(1600, Math.Min(4096 / ratio, Math.Sqrt(2_000_000 / ratio)));
        uint width = (uint)Math.Max(1, pixels);
        uint height = (uint)Math.Max(1, pixels * ratio);
        using var output = new InMemoryRandomAccessStream();
        var options = new PdfPageRenderOptions
        {
            DestinationWidth = width, DestinationHeight = height, BitmapEncoderId = BitmapEncoder.JpegEncoderId
        };
        await page.RenderToStreamAsync(output, options).AsTask(token).ConfigureAwait(false);
        if (output.Size is 0 or > 2 * 1024 * 1024)
            throw new InvalidDataException("The rendered PDF page exceeds the preview limit.");
        using var stream = output.AsStreamForRead();
        stream.Position = 0;
        var bytes = new byte[(int)output.Size];
        await stream.ReadExactlyAsync(bytes, token).ConfigureAwait(false);
        file.CheckUnchanged();
        return new { count = pdf.PageCount, width, height, base64 = Convert.ToBase64String(bytes) };
    }
}
