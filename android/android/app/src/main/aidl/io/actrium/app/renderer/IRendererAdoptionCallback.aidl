package io.actrium.app.renderer;

/** Reply channel for an asynchronous adoptCommittedPackage call. */
oneway interface IRendererAdoptionCallback {
    /** errorMessage is null once the candidate is displayed; otherwise the adoption error. */
    void onAdoptionComplete(String errorMessage);
}
