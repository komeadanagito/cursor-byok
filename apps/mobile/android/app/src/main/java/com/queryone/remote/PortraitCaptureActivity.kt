package com.queryone.remote

import com.journeyapps.barcodescanner.CaptureActivity

/**
 * Forces ZXing barcode scanning into portrait orientation.
 * ZXing's default CaptureActivity declares sensorLandscape in its library manifest.
 */
class PortraitCaptureActivity : CaptureActivity()
