package io.actrium.app.home;

import android.graphics.Bitmap;
import android.os.ParcelFileDescriptor;

interface IGuestPdf {
    int openDocument(in ParcelFileDescriptor descriptor);
    Bitmap renderPage(int index, int targetWidth);
}
