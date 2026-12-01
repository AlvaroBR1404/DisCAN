using System.Runtime.InteropServices;
using System.Runtime.Versioning;

namespace DisCAM.AudioAgent;

public enum LoopbackMode
{
    IncludeTargetProcessTree = 0,
    ExcludeTargetProcessTree = 1
}

/// <summary>
/// Native Windows 10 (build 20348+) / Windows 11 WASAPI Application Process Loopback capture.
/// Captures 48 kHz, 16-bit signed stereo PCM either:
///   - Excluding a target process tree (e.g., Discord.exe -> all system audio WITHOUT Discord voices!)
///   - Including only a target process tree (e.g., a specific game/window!)
/// Zero external NuGet packages required.
/// </summary>
[SupportedOSPlatform("windows")]
public sealed class WasapiProcessLoopback : IDisposable
{
    private const string VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK = "VAD\\Process_Loopback";
    private const ushort VT_BLOB = 65;

    private const uint AUDCLNT_SHAREMODE_SHARED = 0;
    private const uint AUDCLNT_STREAMFLAGS_LOOPBACK = 0x00020000;
    private const uint AUDCLNT_STREAMFLAGS_EVENTCALLBACK = 0x00040000;
    private const uint AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM = 0x80000000;
    private const uint AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY = 0x08000000;
    private const uint AUDCLNT_BUFFERFLAGS_SILENT = 0x00000002;

    private const int SampleRate = 48000;
    private const ushort Channels = 2;
    private const ushort WAVE_FORMAT_PCM = 1;
    private const ushort WAVE_FORMAT_IEEE_FLOAT = 3;
    private const int OutputBytesPerFrame = Channels * 2; // Output is always 16-bit stereo PCM (4 bytes/frame)

    private static Guid IID_IAudioClient = new("1CB9AD4C-DBFA-4c32-B178-C2F568A703B2");
    private static Guid IID_IAudioCaptureClient = new("C8ADBD64-E71E-48a0-A4DE-185C395CD317");

    private CancellationTokenSource? _cts;
    private Thread? _captureThread;
    private readonly object _lock = new();

    public bool IsRunning { get; private set; }
    public int CurrentTargetPid { get; private set; }
    public LoopbackMode CurrentMode { get; private set; }

    public void Start(int targetPid, LoopbackMode mode, Action<byte[], int> onPcmData, Action<string>? onError = null)
    {
        Stop();

        lock (_lock)
        {
            CurrentTargetPid = targetPid;
            CurrentMode = mode;
            _cts = new CancellationTokenSource();
            var token = _cts.Token;
            var readyEvent = new ManualResetEventSlim(false);
            string? startupError = null;

            _captureThread = new Thread(() =>
            {
                try
                {
                    RunCaptureLoop(targetPid, mode, onPcmData, readyEvent, token);
                }
                catch (Exception ex)
                {
                    startupError = ex.Message;
                    readyEvent.Set();
                    onError?.Invoke(ex.Message);
                }
                finally
                {
                    IsRunning = false;
                }
            })
            {
                IsBackground = true,
                Name = "DisCAM-WASAPI-Loopback",
                Priority = ThreadPriority.AboveNormal
            };
            // MTA is required for ActivateAudioInterfaceAsync
            _captureThread.SetApartmentState(ApartmentState.MTA);
            _captureThread.Start();

            readyEvent.Wait(TimeSpan.FromSeconds(5));
            if (startupError != null)
            {
                throw new InvalidOperationException(startupError);
            }
            IsRunning = true;
        }
    }

    public void Stop()
    {
        Thread? threadToJoin = null;
        lock (_lock)
        {
            if (_cts != null)
            {
                try { _cts.Cancel(); } catch { }
                _cts.Dispose();
                _cts = null;
            }
            threadToJoin = _captureThread;
            _captureThread = null;
            IsRunning = false;
        }

        if (threadToJoin != null && threadToJoin.IsAlive && Thread.CurrentThread != threadToJoin)
        {
            threadToJoin.Join(1500);
        }
    }

    private static void RunCaptureLoop(
        int targetPid,
        LoopbackMode mode,
        Action<byte[], int> onPcmData,
        ManualResetEventSlim readyEvent,
        CancellationToken token)
    {
        var activationParams = new AUDIOCLIENT_ACTIVATION_PARAMS
        {
            ActivationType = 1, // AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK
            TargetProcessId = (uint)targetPid,
            ProcessLoopbackMode = (uint)mode
        };

        int paramsSize = Marshal.SizeOf<AUDIOCLIENT_ACTIVATION_PARAMS>();
        IntPtr paramsPtr = Marshal.AllocCoTaskMem(paramsSize);
        IntPtr formatPtr = IntPtr.Zero;
        IAudioClient? audioClient = null;
        IAudioCaptureClient? captureClient = null;
        AutoResetEvent? sampleReadyEvent = null;

        try
        {
            Marshal.StructureToPtr(activationParams, paramsPtr, false);

            var propVariant = new PROPVARIANT_BLOB
            {
                vt = VT_BLOB,
                blob = new BLOB
                {
                    cbSize = (uint)paramsSize,
                    pBlobData = paramsPtr
                }
            };

            var handler = new ActivateCompletionHandler();
            int hr = ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                ref IID_IAudioClient,
                ref propVariant,
                handler,
                out IntPtr operationPtr);

            if (hr < 0)
            {
                throw new COMException(
                    $"ActivateAudioInterfaceAsync falhou (HRESULT 0x{hr:X8}). Requer Windows 10 build 20348+ ou Windows 11.",
                    hr);
            }

            if (operationPtr != IntPtr.Zero)
            {
                Marshal.Release(operationPtr);
            }

            if (!handler.Wait(TimeSpan.FromSeconds(5)))
            {
                throw new TimeoutException("Tempo esgotado aguardando ativação do WASAPI Process Loopback.");
            }

            if (handler.ActivateHResult < 0 || handler.ActivatedInterface == null)
            {
                throw new COMException(
                    $"Ativação do áudio por processo falhou (HRESULT 0x{handler.ActivateHResult:X8}).",
                    handler.ActivateHResult);
            }

            audioClient = (IAudioClient)handler.ActivatedInterface;

            // Prefer 32-bit IEEE Float @ 48 kHz Stereo (Windows Audio Engine's native internal mix format!)
            // and convert to 16-bit PCM in C#. Fallback to 16-bit PCM if needed.
            bool inputIsFloat32 = true;
            int inputBytesPerFrame = Channels * 4; // 8 bytes per stereo float32 frame

            var floatFormat = new WAVEFORMATEX
            {
                wFormatTag = WAVE_FORMAT_IEEE_FLOAT,
                nChannels = Channels,
                nSamplesPerSec = SampleRate,
                wBitsPerSample = 32,
                nBlockAlign = (ushort)(Channels * 4),
                nAvgBytesPerSec = (uint)(SampleRate * Channels * 4),
                cbSize = 0
            };

            formatPtr = Marshal.AllocCoTaskMem(Marshal.SizeOf<WAVEFORMATEX>());
            Marshal.StructureToPtr(floatFormat, formatPtr, false);

            uint streamFlags = AUDCLNT_STREAMFLAGS_LOOPBACK
                             | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                             | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                             | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

            hr = audioClient.Initialize(AUDCLNT_SHAREMODE_SHARED, streamFlags, 0, 0, formatPtr, IntPtr.Zero);
            if (hr < 0)
            {
                // Fallback to 16-bit PCM
                inputIsFloat32 = false;
                inputBytesPerFrame = OutputBytesPerFrame;
                var pcmFormat = new WAVEFORMATEX
                {
                    wFormatTag = WAVE_FORMAT_PCM,
                    nChannels = Channels,
                    nSamplesPerSec = SampleRate,
                    wBitsPerSample = 16,
                    nBlockAlign = (ushort)OutputBytesPerFrame,
                    nAvgBytesPerSec = (uint)(SampleRate * OutputBytesPerFrame),
                    cbSize = 0
                };
                Marshal.StructureToPtr(pcmFormat, formatPtr, false);
                hr = audioClient.Initialize(AUDCLNT_SHAREMODE_SHARED, streamFlags, 0, 0, formatPtr, IntPtr.Zero);
            }
            if (hr < 0)
            {
                throw new COMException($"IAudioClient.Initialize falhou (HRESULT 0x{hr:X8}).", hr);
            }

            sampleReadyEvent = new AutoResetEvent(false);
            hr = audioClient.SetEventHandle(sampleReadyEvent.SafeWaitHandle.DangerousGetHandle());
            if (hr < 0)
            {
                throw new COMException($"IAudioClient.SetEventHandle falhou (HRESULT 0x{hr:X8}).", hr);
            }

            hr = audioClient.GetService(ref IID_IAudioCaptureClient, out object captureObj);
            if (hr < 0 || captureObj == null)
            {
                throw new COMException($"IAudioClient.GetService(IAudioCaptureClient) falhou (HRESULT 0x{hr:X8}).", hr);
            }
            captureClient = (IAudioCaptureClient)captureObj;

            hr = audioClient.Start();
            if (hr < 0)
            {
                throw new COMException($"IAudioClient.Start falhou (HRESULT 0x{hr:X8}).", hr);
            }

            readyEvent.Set();

            float[] floatScratch = new float[SampleRate * Channels];
            byte[] outPcmBuffer = new byte[SampleRate * OutputBytesPerFrame];

            while (!token.IsCancellationRequested)
            {
                sampleReadyEvent.WaitOne(40);
                if (token.IsCancellationRequested) break;

                while (!token.IsCancellationRequested)
                {
                    hr = captureClient.GetNextPacketSize(out uint packetFrames);
                    if (hr < 0 || packetFrames == 0) break;

                    hr = captureClient.GetBuffer(
                        out IntPtr dataPtr,
                        out uint framesRead,
                        out uint flags,
                        out _,
                        out _);

                    if (hr < 0) break;

                    try
                    {
                        int outByteCount = (int)framesRead * OutputBytesPerFrame;
                        if (outByteCount > 0)
                        {
                            if (outByteCount > outPcmBuffer.Length)
                            {
                                outPcmBuffer = new byte[outByteCount];
                            }

                            if ((flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0 || dataPtr == IntPtr.Zero)
                            {
                                Array.Clear(outPcmBuffer, 0, outByteCount);
                            }
                            else if (inputIsFloat32)
                            {
                                int sampleCount = (int)framesRead * Channels;
                                if (sampleCount > floatScratch.Length)
                                {
                                    floatScratch = new float[sampleCount];
                                }
                                Marshal.Copy(dataPtr, floatScratch, 0, sampleCount);
                                for (int i = 0; i < sampleCount; i++)
                                {
                                    float f = floatScratch[i];
                                    if (f > 1.0f) f = 1.0f;
                                    else if (f < -1.0f) f = -1.0f;
                                    short s = (short)MathF.Round(f * 32767.0f);
                                    outPcmBuffer[i * 2] = (byte)(s & 0xFF);
                                    outPcmBuffer[i * 2 + 1] = (byte)((s >> 8) & 0xFF);
                                }
                            }
                            else
                            {
                                int rawBytes = (int)framesRead * inputBytesPerFrame;
                                Marshal.Copy(dataPtr, outPcmBuffer, 0, rawBytes);
                            }

                            onPcmData(outPcmBuffer, outByteCount);
                        }
                    }
                    finally
                    {
                        captureClient.ReleaseBuffer(framesRead);
                    }
                }
            }

            try { audioClient.Stop(); } catch { }
        }
        finally
        {
            readyEvent.Set();
            sampleReadyEvent?.Dispose();
            if (captureClient != null) Marshal.ReleaseComObject(captureClient);
            if (audioClient != null) Marshal.ReleaseComObject(audioClient);
            if (formatPtr != IntPtr.Zero) Marshal.FreeCoTaskMem(formatPtr);
            if (paramsPtr != IntPtr.Zero) Marshal.FreeCoTaskMem(paramsPtr);
        }
    }

    public void Dispose()
    {
        Stop();
    }

    // ===================== Win32 / COM Interop =====================

    [DllImport("mmdevapi.dll", ExactSpelling = true, PreserveSig = true)]
    private static extern int ActivateAudioInterfaceAsync(
        [MarshalAs(UnmanagedType.LPWStr)] string deviceInterfacePath,
        [In] ref Guid riid,
        [In] ref PROPVARIANT_BLOB activationParams,
        [MarshalAs(UnmanagedType.Interface)] IActivateAudioInterfaceCompletionHandler completionHandler,
        out IntPtr activationOperation);

    [StructLayout(LayoutKind.Sequential)]
    private struct AUDIOCLIENT_ACTIVATION_PARAMS
    {
        public uint ActivationType;
        public uint TargetProcessId;
        public uint ProcessLoopbackMode;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct BLOB
    {
        public uint cbSize;
        public IntPtr pBlobData;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PROPVARIANT_BLOB
    {
        public ushort vt;
        public ushort wReserved1;
        public ushort wReserved2;
        public ushort wReserved3;
        public BLOB blob;
    }

    [StructLayout(LayoutKind.Sequential, Pack = 1)]
    private struct WAVEFORMATEX
    {
        public ushort wFormatTag;
        public ushort nChannels;
        public uint nSamplesPerSec;
        public uint nAvgBytesPerSec;
        public ushort nBlockAlign;
        public ushort wBitsPerSample;
        public ushort cbSize;
    }

    [ComImport]
    [Guid("94EA2B94-E9CC-49E0-C0FF-EE64CA8F5B90")]
    [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IAgileObject
    {
    }

    [ComImport]
    [Guid("41D949AB-9862-444A-80F6-C261334DA5EB")]
    [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IActivateAudioInterfaceCompletionHandler
    {
        [PreserveSig]
        int ActivateCompleted([MarshalAs(UnmanagedType.Interface)] IActivateAudioInterfaceAsyncOperation activateOperation);
    }

    [ComImport]
    [Guid("72A22D78-CDE4-431D-B8CC-843A71199B6D")]
    [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IActivateAudioInterfaceAsyncOperation
    {
        [PreserveSig]
        int GetActivateResult(out int activateResult, [MarshalAs(UnmanagedType.IUnknown)] out object? activatedInterface);
    }

    [ComImport]
    [Guid("1CB9AD4C-DBFA-4c32-B178-C2F568A703B2")]
    [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IAudioClient
    {
        [PreserveSig]
        int Initialize(uint shareMode, uint streamFlags, long hnsBufferDuration, long hnsPeriodicity, IntPtr pFormat, IntPtr audioSessionGuid);
        [PreserveSig]
        int GetBufferSize(out uint numBufferFrames);
        [PreserveSig]
        int GetStreamLatency(out long phnsLatency);
        [PreserveSig]
        int GetCurrentPadding(out uint numPaddingFrames);
        [PreserveSig]
        int IsFormatSupported(uint shareMode, IntPtr pFormat, out IntPtr ppClosestMatch);
        [PreserveSig]
        int GetMixFormat(out IntPtr ppDeviceFormat);
        [PreserveSig]
        int GetDevicePeriod(out long phnsDefaultDevicePeriod, out long phnsMinimumDevicePeriod);
        [PreserveSig]
        int Start();
        [PreserveSig]
        int Stop();
        [PreserveSig]
        int Reset();
        [PreserveSig]
        int SetEventHandle(IntPtr eventHandle);
        [PreserveSig]
        int GetService([In] ref Guid riid, [MarshalAs(UnmanagedType.IUnknown)] out object ppv);
    }

    [ComImport]
    [Guid("C8ADBD64-E71E-48a0-A4DE-185C395CD317")]
    [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IAudioCaptureClient
    {
        [PreserveSig]
        int GetBuffer(out IntPtr ppData, out uint numFramesToRead, out uint pdwFlags, out ulong devicePosition, out ulong qpcPosition);
        [PreserveSig]
        int ReleaseBuffer(uint numFramesRead);
        [PreserveSig]
        int GetNextPacketSize(out uint numFramesInNextPacket);
    }

    private sealed class ActivateCompletionHandler : IActivateAudioInterfaceCompletionHandler, IAgileObject
    {
        private readonly ManualResetEventSlim _done = new(false);

        public int ActivateHResult { get; private set; }
        public object? ActivatedInterface { get; private set; }

        public int ActivateCompleted(IActivateAudioInterfaceAsyncOperation activateOperation)
        {
            try
            {
                int hr = activateOperation.GetActivateResult(out int activateHr, out object? iface);
                ActivateHResult = hr < 0 ? hr : activateHr;
                ActivatedInterface = iface;
            }
            catch (Exception ex)
            {
                ActivateHResult = ex.HResult;
            }
            finally
            {
                _done.Set();
            }
            return 0;
        }

        public bool Wait(TimeSpan timeout) => _done.Wait(timeout);
    }
}
