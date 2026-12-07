using System.Net;

namespace Actrium.Windows;

internal static class BrowserHomeDocumentPolicy
{
    public const string Title = "Start Page";

    public static string BuildDocument(
        IReadOnlyList<BrowserBookmarkItemSnapshot> bookmarks,
        IReadOnlyList<BrowserHistoryItemSnapshot> history)
    {
        var favorites = BuildSection("Favorites", bookmarks.Select(item => (item.Title, item.Address)));
        var recent = BuildSection("Recently Visited", history.Select(item => (item.Title, item.Address)));
        var content = favorites + recent;
        if (content.Length == 0)
        {
            content = """
                <section class="empty">
                  <h1>Enter a URL</h1>
                  <p>Your favorites and recent history will appear here</p>
                </section>
                """;
        }

        return $$"""
        <!doctype html>
        <html>
          <head>
            <meta charset="utf-8">
            <title>{{Title}}</title>
            <style>
              {{BrowserDocumentStylePolicy.RootCss}}
              body {
                margin: 0;
                font-family: var(--ui-font);
                background: var(--page-background);
                color: var(--page-foreground);
              }
              main {
                box-sizing: border-box;
                max-width: 900px;
                margin: 0 auto;
                padding: 40px;
              }
              section + section { margin-top: 32px; }
              h1, h2 { font-size: 18px; margin: 0 0 16px; }
              .empty { padding: 80px 0; text-align: center; }
              .empty p { color: var(--muted-foreground); }
              ul {
                display: grid;
                grid-template-columns: repeat(auto-fit, minmax(160px, 1fr));
                gap: 12px;
                padding: 0;
                list-style: none;
              }
              a {
                display: block;
                padding: 14px;
                border: 1px solid var(--border);
                border-radius: 6px;
                background: var(--card-background);
                color: var(--page-foreground);
                overflow-wrap: anywhere;
                text-decoration: none;
              }
              a:hover, a:focus-visible { color: var(--accent); }
            </style>
          </head>
          <body>
            <main>{{content}}<p role="status" data-open-error hidden></p></main>
            <script>
              document.querySelector("main").addEventListener("click", async event => {
                const link = event.target.closest('a[href^="actr://"]');
                if (!link || !window.actriumHost) return;
                event.preventDefault();
                const error = document.querySelector("[data-open-error]");
                error.hidden = true;
                try {
                  await window.actriumHost.openTab({ url: link.getAttribute("href") });
                } catch (cause) {
                  error.textContent = cause?.message || "Could not open the bookmark.";
                  error.hidden = false;
                }
              });
            </script>
          </body>
        </html>
        """;
    }

    private static string BuildSection(string heading, IEnumerable<(string Title, string Address)> items)
    {
        var links = new List<string>();
        foreach (var item in items)
        {
            if (!BrowserBookmarkStore.TryNormalizeBookmarkAddress(item.Address, out var address))
                continue;
            links.Add($"<li><a href=\"{WebUtility.HtmlEncode(address)}\">{WebUtility.HtmlEncode(item.Title)}</a></li>");
            if (links.Count == 12)
                break;
        }
        return links.Count == 0 ? "" : $"<section><h2>{heading}</h2><ul>{string.Concat(links)}</ul></section>";
    }
}
