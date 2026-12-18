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

        CheckComposition(edit, tab);
        CheckOverlay(edit, tab);
        return Task.CompletedTask;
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
