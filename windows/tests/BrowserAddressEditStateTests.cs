using Actrium.Windows;

internal static class BrowserAddressEditStateTests
{
    private const string ComposedDraft = "prefix\u4e2d\u6587";

    public static Task RunAsync()
    {
        var tab = Guid.NewGuid();
        var edit = new BrowserAddressEditState();
        edit.Bind(tab, "");
        edit.Bind(tab, "https://initial/");
        Check(edit.Text == "https://initial/" && !edit.IsEditing, "A focused but untouched address must follow navigation.");

        edit.Edit("");
        edit.Bind(tab, "https://redirect/");
        Check(edit.Text == "" && edit.IsEditing, "Deleting the entire URL must protect the empty draft.");
        edit.EndEdit();
        Check(edit.Text == "https://redirect/" && !edit.IsEditing, "Cancelling must reveal the latest URL.");
        edit.Edit("search terms");
        edit.Bind(tab, "https://search/");
        edit.EndEdit();
        Check(edit.Text == "https://search/", "Submitting must release the draft even before focus moves.");

        CheckPresentation();
        CheckComposition(edit, tab);
        CheckOverlay(edit, tab);
        return Task.CompletedTask;
    }

    private static void CheckPresentation()
    {
        var tab = Guid.NewGuid();
        var edit = new BrowserAddressEditState();
        const string web = "https://www.example.com:8443/path?q=1#section";
        const string app = "actr://realm.example/echo";
        edit.Bind(tab, web);
        Check(edit.GetText(false) == "example.com" && edit.GetText(true) == web,
            "Focus must reveal the full URL without changing the navigation target.");
        var selection = edit.Capture(0, web.Length)!;
        Check(selection.SelectAll, "Focus restoration must use the full URL length.");
        edit.Bind(tab, "http://docs.www.example.com/path");
        Check(edit.GetText(false) == "docs.www.example.com", "Only a leading www. may be removed.");
        edit.Bind(tab, "file:///C:/report.html");
        Check(edit.GetText(false) == "file:///C:/report.html", "Ordinary files must keep their path.");
        edit.Bind(tab, app, "Echo");
        Check(edit.GetText(false) == "Echo" && edit.GetText(true) == app, "Show the app title until focused.");
        edit.Edit("unfinished");
        edit.Bind(tab, app, "Updated");
        Check(edit.GetText(true) == "unfinished", "A title update must not overwrite input.");
        edit.EndEdit();
        Check(edit.GetText(true) == app && edit.GetText(false) == "Updated", "Blur must reveal the latest title.");
        edit.Bind(tab, "file:///C:/echo.actr", "Local Echo");
        Check(edit.GetText(false) == "Local Echo" && edit.GetText(true) == "file:///C:/echo.actr",
            "Local apps must retain their editable file URL.");
        edit.Bind(tab, app, "Echo", "actr://realm.example/next");
        Check(edit.GetText(false) == "actr://realm.example/next", "Do not show the previous app during discovery.");
        edit.Bind(tab, app, "Echo", "");
        Check(edit.GetText(false) == "" && edit.GetText(true) == "", "A hidden invite must stay hidden.");
        edit.Bind(Guid.NewGuid(), NavigationPolicy.ActrDiscoveryAddress, "ACTR Discovery");
        Check(edit.GetText(false) == "about:actr-discovery", "System tabs must show their internal URL.");
        edit.Bind(tab, NavigationPolicy.HistoryAddress);
        Check(edit.GetText(false) == "about:history", "History must keep its internal URL.");
        edit.Bind(tab, NavigationPolicy.HomeAddress);
        Check(edit.GetText(false) == "" && edit.GetText(true) == "", "Home must stay blank.");
    }

    private static void CheckComposition(BrowserAddressEditState edit, Guid tab)
    {
        edit.BeginComposition(edit.Text);
        edit.Edit("in progress");
        edit.Bind(tab, "https://next/");
        Check(edit.IsComposing, "A model update cannot terminate composition.");
        edit.EndComposition("https://search/");
        Check(!edit.IsEditing && edit.Text == "https://next/", "Cancelled composition must release the pending URL.");

        edit.Edit("prefix");
        edit.BeginComposition(edit.Text);
        edit.Bind(tab, "https://last/");
        edit.EndComposition(ComposedDraft);
        Check(edit.IsEditing && edit.Text == ComposedDraft, "An IME result must survive an incoming URL.");
        edit.BeginComposition(edit.Text);
        edit.EndComposition(ComposedDraft);
        Check(edit.Text == ComposedDraft, "Cancelling a later composition must retain the existing draft.");
    }

    private static void CheckOverlay(BrowserAddressEditState edit, Guid tab)
    {
        var draft = edit.Capture(1, 3)!;
        edit.EndEdit();
        edit.Bind(tab, "https://new/");
        Check(edit.TryRestore(draft) && edit.Text == ComposedDraft, "The same tab must recover its draft.");
        Check(draft.Start == 1 && draft.Length == 3, "An overlay must preserve the selection.");
        edit.EndEdit();
        var selected = edit.Capture(0, edit.Text.Length)!;
        edit.Bind(tab, "https://newer/");
        Check(edit.TryRestore(selected) && selected.SelectAll && edit.Text == "https://newer/",
            "Restoring a clean selection must not restore an obsolete address.");

        edit.Edit("private draft");
        Check(!edit.TryRestore(draft) && edit.Text == "private draft", "An older overlay cannot overwrite new input.");
        edit.EndEdit();
        Check(!edit.TryRestore(draft) && edit.Text == "https://newer/",
            "Closing Find after a later edit lost focus must not revive an old draft.");

        edit.Edit("different tab draft");
        var beforeSwitch = edit.Capture(1, 0)!;
        edit.BeginComposition(edit.Text);
        edit.Bind(Guid.NewGuid(), "about:history");
        edit.EndComposition("late result");
        Check(!edit.IsComposing && !edit.IsEditing && !edit.TryRestore(beforeSwitch) && edit.Text == "about:history",
            "Changing tabs must invalidate the previous draft, composition and overlay.");
        edit.Bind(tab, "https://back/");
        Check(!edit.TryRestore(beforeSwitch), "Revisiting a tab cannot revive a discarded edit.");
    }

    private static void Check(bool ok, string message)
    {
        if (!ok)
            throw new InvalidOperationException(message);
    }
}
