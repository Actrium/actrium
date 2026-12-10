package io.actrium.app.renderer;

/**
 * Reply channel for an asynchronous commitPackage. The renderer invokes it
 * once its main thread has published or rejected the staged package, so the
 * host never blocks waiting for the commit.
 */
oneway interface IRendererCommitCallback {
    /** errorMessage is null on success; otherwise the commit error. */
    void onCommitComplete(String errorMessage);
}
