// The camera that looks for the code on the computer, and the question if Rustle may use it.
package com.j3vb.rustle

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import android.util.Log
import android.util.Size
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.Preview
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.j3vb.rustle.ui.CameraOff
import com.j3vb.rustle.ui.CodeFrame
import java.util.concurrent.Executors
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.suspendCancellableCoroutine

@Composable
fun CodeCamera(onRead: (String) -> Unit, modifier: Modifier) {
    val context = LocalContext.current
    val activity = LocalActivity.current
    var allowed by remember { mutableStateOf(context.mayUseCamera()) }
    var asked by rememberSaveable { mutableStateOf(false) }
    var broken by remember { mutableStateOf(false) }
    // Set by the button: after a second no the phone does not ask any more, and only its settings help.
    var pressed by rememberSaveable { mutableStateOf(false) }
    val question = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { yes ->
        allowed = yes
        val asksAgain = activity?.shouldShowRequestPermissionRationale(Manifest.permission.CAMERA) == true
        if (!yes && pressed && !asksAgain) context.openAppSettings()
        pressed = false
    }
    // Back from the settings of the phone it can be allowed.
    LifecycleResumeEffect(Unit) {
        allowed = context.mayUseCamera()
        onPauseOrDispose {}
    }
    LaunchedEffect(Unit) {
        if (!allowed && !asked) {
            asked = true
            question.launch(Manifest.permission.CAMERA)
        }
    }
    when {
        broken -> CameraOff(BROKEN, "Try again", modifier) { broken = false }
        allowed -> LiveCamera(onRead, { broken = true }, modifier)
        else -> CameraOff("Rustle needs the camera to scan the code.", "Allow the camera", modifier) {
            pressed = true
            question.launch(Manifest.permission.CAMERA)
        }
    }
}

private const val BROKEN = "The camera does not work now. Close other apps that use it and try again."

private fun Context.mayUseCamera() =
    checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED

private fun Context.openAppSettings() = startActivity(
    Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", packageName, null)),
)

@Composable
private fun LiveCamera(onRead: (String) -> Unit, onBroken: () -> Unit, modifier: Modifier) {
    val context = LocalContext.current
    val owner = LocalLifecycleOwner.current
    val read by rememberUpdatedState(onRead)
    val view = remember {
        PreviewView(context).apply {
            // Drawn like any other view, so the round corners cut it off.
            implementationMode = PreviewView.ImplementationMode.COMPATIBLE
        }
    }
    LaunchedEffect(owner) {
        try {
            look(owner, view) { read(it) }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            // CameraX has many kinds of trouble: no camera, taken by another app, switched off by the phone.
            Log.w("Rustle", "The camera did not start", e)
            onBroken()
        }
    }
    Box(modifier, contentAlignment = Alignment.Center) {
        AndroidView({ view }, Modifier.fillMaxSize())
        CodeFrame()
    }
}

/** Shows what the camera sees and gives every code in it, until it is cancelled. */
private suspend fun look(owner: LifecycleOwner, view: PreviewView, onRead: (String) -> Unit) {
    val cameras = cameras(view.context)
    val thread = Executors.newSingleThreadExecutor()
    val preview = Preview.Builder().build()
    val sharp = ResolutionStrategy(Size(1280, 720), ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER)
    val frames = ImageAnalysis.Builder()
        .setResolutionSelector(ResolutionSelector.Builder().setResolutionStrategy(sharp).build())
        .build()
    try {
        val reader = QrReader()
        frames.setAnalyzer(thread) { image ->
            val text = image.use {
                val light = it.planes[0]
                reader.read(light.buffer, light.rowStride, it.width, it.height)
            }
            if (text != null) view.post { onRead(text) }
        }
        preview.surfaceProvider = view.surfaceProvider
        val back = CameraSelector.DEFAULT_BACK_CAMERA
        val camera = if (cameras.hasCamera(back)) back else CameraSelector.DEFAULT_FRONT_CAMERA
        cameras.bindToLifecycle(owner, camera, preview, frames)
        awaitCancellation()
    } finally {
        // Only these two: after turning the phone the new screen may have the camera already.
        cameras.unbind(preview, frames)
        frames.clearAnalyzer()
        thread.shutdown()
    }
}

private suspend fun cameras(context: Context): ProcessCameraProvider = suspendCancellableCoroutine { waiting ->
    val coming = ProcessCameraProvider.getInstance(context)
    coming.addListener(
        {
            try {
                waiting.resume(coming.get())
            } catch (e: Exception) {
                waiting.resumeWithException(e)
            }
        },
        context.mainExecutor,
    )
}
