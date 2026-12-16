// 假的操作登记表：从契约示例 docs/03-规范/契约/示例/operation-registry.v1.0.json（内核 listOperations 的导出）
// 原样摘出六种操作，只改了 implemented：真实登记表现在全是 false（算法在 N06），假数据层假装白平衡、影调、色彩
// 已经有算法，用来验证"内核没实现的不出现""需要专用控件的（曲线）不自动生成滑块"。
// 和示例不一致时 tests/fake-backend.test.mjs 会失败；示例更新后重新摘一次。
import type { RegistryExport } from '../../contract/shimmer-contract.ts'

export const FAKE_IMPLEMENTED = ["adjust.whiteBalance","adjust.tone","adjust.color"] as const

export const FAKE_REGISTRY: RegistryExport = {
  "format": "shimmer.registry",
  "formatVersion": "1.0",
  "layerKinds": [
    {
      "kind": "adjustment",
      "name": {
        "zh": "调整图层",
        "en": "Adjustment layer"
      },
      "description": {
        "zh": "一组调整，可加蒙版只作用于局部。最底下的基础调整图层不能删除和移动",
        "en": "A set of adjustments, optionally masked to a local area. The bottom base adjustment layer cannot be removed or moved"
      },
      "properties": []
    },
    {
      "kind": "retouch",
      "name": {
        "zh": "修复图层",
        "en": "Retouch layer"
      },
      "description": {
        "zh": "修复画笔和液化",
        "en": "Healing and liquify"
      },
      "properties": []
    },
    {
      "kind": "pixel",
      "name": {
        "zh": "像素图层",
        "en": "Pixel layer"
      },
      "description": {
        "zh": "引用一份图像资产（生成的内容或导入的图片），带位置、缩放、旋转",
        "en": "References an image asset (generated content or an imported picture) with position, scale and rotation"
      },
      "properties": [
        {
          "name": "center",
          "label": {
            "zh": "位置",
            "en": "Position"
          },
          "description": {
            "zh": "图像中心在原图坐标里的位置",
            "en": "Centre of the image in source coordinates"
          },
          "value": {
            "type": "point",
            "default": [
              0.5,
              0.5
            ]
          }
        },
        {
          "name": "scale",
          "label": {
            "zh": "缩放",
            "en": "Scale"
          },
          "description": {
            "zh": "1 表示图像的长边等于原图的长边",
            "en": "1 means the image's long edge equals the source's long edge"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0.01,
            "max": 100,
            "softMin": 0.01,
            "softMax": 100,
            "default": 1,
            "step": 0.01
          }
        },
        {
          "name": "rotation",
          "label": {
            "zh": "旋转",
            "en": "Rotation"
          },
          "description": {
            "zh": "顺时针为正",
            "en": "Clockwise is positive"
          },
          "value": {
            "type": "number",
            "unit": "degrees",
            "min": -180,
            "max": 180,
            "softMin": -180,
            "softMax": 180,
            "default": 0,
            "step": 0.1
          }
        }
      ]
    }
  ],
  "layerProperties": [
    {
      "name": "opacity",
      "label": {
        "zh": "不透明度",
        "en": "Opacity"
      },
      "description": {
        "zh": "图层效果的强度，0 等于没有这一层",
        "en": "Strength of the layer; 0 is the same as no layer"
      },
      "value": {
        "type": "number",
        "unit": "none",
        "min": 0,
        "max": 1,
        "softMin": 0,
        "softMax": 1,
        "default": 1,
        "step": 0.01
      }
    },
    {
      "name": "blendMode",
      "label": {
        "zh": "混合模式",
        "en": "Blend mode"
      },
      "description": {
        "zh": "图层结果与下方结果的合成方式",
        "en": "How the layer's result combines with the result below it"
      },
      "value": {
        "type": "choice",
        "options": [
          {
            "value": "normal",
            "label": {
              "zh": "正常",
              "en": "Normal"
            }
          },
          {
            "value": "multiply",
            "label": {
              "zh": "正片叠底",
              "en": "Multiply"
            }
          },
          {
            "value": "screen",
            "label": {
              "zh": "滤色",
              "en": "Screen"
            }
          },
          {
            "value": "overlay",
            "label": {
              "zh": "叠加",
              "en": "Overlay"
            }
          },
          {
            "value": "softLight",
            "label": {
              "zh": "柔光",
              "en": "Soft light"
            }
          },
          {
            "value": "darken",
            "label": {
              "zh": "变暗",
              "en": "Darken"
            }
          },
          {
            "value": "lighten",
            "label": {
              "zh": "变亮",
              "en": "Lighten"
            }
          },
          {
            "value": "color",
            "label": {
              "zh": "颜色",
              "en": "Color"
            }
          },
          {
            "value": "luminosity",
            "label": {
              "zh": "明度",
              "en": "Luminosity"
            }
          }
        ],
        "default": "normal"
      }
    }
  ],
  "maskShapes": [
    {
      "value": "brush",
      "label": {
        "zh": "画笔",
        "en": "Brush"
      }
    },
    {
      "value": "linearGradient",
      "label": {
        "zh": "线性渐变",
        "en": "Linear gradient"
      }
    },
    {
      "value": "radialGradient",
      "label": {
        "zh": "径向渐变",
        "en": "Radial gradient"
      }
    },
    {
      "value": "luminanceRange",
      "label": {
        "zh": "亮度范围",
        "en": "Luminance range"
      }
    },
    {
      "value": "colorRange",
      "label": {
        "zh": "颜色范围",
        "en": "Color range"
      }
    },
    {
      "value": "bitmap",
      "label": {
        "zh": "位图",
        "en": "Bitmap"
      }
    }
  ],
  "operations": [
    {
      "type": "adjust.whiteBalance",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 10,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "白平衡",
        "en": "White balance"
      },
      "description": {
        "zh": "相对于当前颜色调冷暖和绿品，0 不变。RAW 的绝对色温在冲洗设置里",
        "en": "Warms/cools and shifts green-magenta relative to the current colours; 0 leaves them unchanged. RAW absolute temperature lives in the develop settings"
      },
      "params": [
        {
          "name": "temperature",
          "label": {
            "zh": "色温",
            "en": "Temperature"
          },
          "description": {
            "zh": "负值偏冷（蓝），正值偏暖（黄）",
            "en": "Negative is cooler (blue), positive warmer (yellow)"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "tint",
          "label": {
            "zh": "色调",
            "en": "Tint"
          },
          "description": {
            "zh": "负值偏绿，正值偏品红",
            "en": "Negative is greener, positive more magenta"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -150,
            "max": 150,
            "softMin": -150,
            "softMax": 150,
            "default": 0,
            "step": 1
          }
        }
      ],
      "implemented": true
    },
    {
      "type": "adjust.tone",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 20,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "影调",
        "en": "Tone"
      },
      "description": {
        "zh": "整体亮度和明暗分布",
        "en": "Overall brightness and tonal distribution"
      },
      "params": [
        {
          "name": "exposure",
          "label": {
            "zh": "曝光",
            "en": "Exposure"
          },
          "description": {
            "zh": "整体变亮或变暗，单位为档，+1 档亮一倍",
            "en": "Brightens or darkens the whole image in stops; +1 doubles the light"
          },
          "value": {
            "type": "number",
            "unit": "ev",
            "min": -10,
            "max": 10,
            "softMin": -5,
            "softMax": 5,
            "default": 0,
            "step": 0.01
          }
        },
        {
          "name": "contrast",
          "label": {
            "zh": "对比度",
            "en": "Contrast"
          },
          "description": {
            "zh": "拉开或压缩明暗差别",
            "en": "Increases or reduces the difference between light and dark"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "highlights",
          "label": {
            "zh": "高光",
            "en": "Highlights"
          },
          "description": {
            "zh": "只调亮部，负值找回过亮的细节",
            "en": "Adjusts bright areas only; negative recovers blown detail"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "shadows",
          "label": {
            "zh": "阴影",
            "en": "Shadows"
          },
          "description": {
            "zh": "只调暗部，正值提亮暗处细节",
            "en": "Adjusts dark areas only; positive opens up shadow detail"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "whites",
          "label": {
            "zh": "白色色阶",
            "en": "Whites"
          },
          "description": {
            "zh": "调整最亮处的位置",
            "en": "Sets the brightest point"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "blacks",
          "label": {
            "zh": "黑色色阶",
            "en": "Blacks"
          },
          "description": {
            "zh": "调整最暗处的位置",
            "en": "Sets the darkest point"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        }
      ],
      "implemented": true
    },
    {
      "type": "adjust.curve",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 30,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "曲线",
        "en": "Curves"
      },
      "description": {
        "zh": "用控制点精细调整明暗和各通道，直线不变",
        "en": "Fine tonal and per-channel control with points; a straight line leaves the image unchanged"
      },
      "params": [
        {
          "name": "rgb",
          "label": {
            "zh": "RGB 曲线",
            "en": "RGB curve"
          },
          "description": {
            "zh": "同时作用于三个通道",
            "en": "Applies to all three channels"
          },
          "value": {
            "type": "curve",
            "default": [
              [
                0,
                0
              ],
              [
                1,
                1
              ]
            ],
            "maxPoints": 16
          }
        },
        {
          "name": "red",
          "label": {
            "zh": "红色通道",
            "en": "Red channel"
          },
          "description": {
            "zh": "只作用于红色通道",
            "en": "Applies to the red channel only"
          },
          "value": {
            "type": "curve",
            "default": [
              [
                0,
                0
              ],
              [
                1,
                1
              ]
            ],
            "maxPoints": 16
          }
        },
        {
          "name": "green",
          "label": {
            "zh": "绿色通道",
            "en": "Green channel"
          },
          "description": {
            "zh": "只作用于绿色通道",
            "en": "Applies to the green channel only"
          },
          "value": {
            "type": "curve",
            "default": [
              [
                0,
                0
              ],
              [
                1,
                1
              ]
            ],
            "maxPoints": 16
          }
        },
        {
          "name": "blue",
          "label": {
            "zh": "蓝色通道",
            "en": "Blue channel"
          },
          "description": {
            "zh": "只作用于蓝色通道",
            "en": "Applies to the blue channel only"
          },
          "value": {
            "type": "curve",
            "default": [
              [
                0,
                0
              ],
              [
                1,
                1
              ]
            ],
            "maxPoints": 16
          }
        }
      ],
      "implemented": false
    },
    {
      "type": "adjust.color",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 40,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "色彩",
        "en": "Color"
      },
      "description": {
        "zh": "整体颜色的浓淡",
        "en": "Overall colour intensity"
      },
      "params": [
        {
          "name": "vibrance",
          "label": {
            "zh": "自然饱和度",
            "en": "Vibrance"
          },
          "description": {
            "zh": "主要加强不鲜艳的颜色，对已经鲜艳的颜色和肤色影响小",
            "en": "Boosts muted colours most, leaving saturated colours and skin tones largely alone"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "saturation",
          "label": {
            "zh": "饱和度",
            "en": "Saturation"
          },
          "description": {
            "zh": "所有颜色一起变浓或变淡，−100 为黑白",
            "en": "Makes all colours stronger or weaker; −100 is black and white"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        }
      ],
      "implemented": true
    },
    {
      "type": "adjust.detail",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 70,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "细节",
        "en": "Detail"
      },
      "description": {
        "zh": "锐化和降噪",
        "en": "Sharpening and noise reduction"
      },
      "params": [
        {
          "name": "sharpenAmount",
          "label": {
            "zh": "锐化数量",
            "en": "Sharpening amount"
          },
          "description": {
            "zh": "锐化的强度，0 不锐化",
            "en": "Strength of sharpening; 0 applies none"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 150,
            "softMin": 0,
            "softMax": 150,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "sharpenRadius",
          "label": {
            "zh": "锐化半径",
            "en": "Sharpening radius"
          },
          "description": {
            "zh": "锐化作用的细节大小（原图像素）",
            "en": "Size of the details being sharpened, in source pixels"
          },
          "value": {
            "type": "number",
            "unit": "pixels",
            "min": 0.5,
            "max": 3,
            "softMin": 0.5,
            "softMax": 3,
            "default": 1,
            "step": 0.1
          }
        },
        {
          "name": "sharpenDetail",
          "label": {
            "zh": "锐化细节",
            "en": "Sharpening detail"
          },
          "description": {
            "zh": "越高越强调细小纹理",
            "en": "Higher values emphasise finer texture"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 25,
            "step": 1
          }
        },
        {
          "name": "sharpenMasking",
          "label": {
            "zh": "锐化蒙版",
            "en": "Sharpening masking"
          },
          "description": {
            "zh": "越高越只锐化边缘、不锐化平坦区域",
            "en": "Higher values restrict sharpening to edges"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "noiseReduction",
          "label": {
            "zh": "明亮度降噪",
            "en": "Luminance noise reduction"
          },
          "description": {
            "zh": "去掉明暗颗粒，0 不降噪",
            "en": "Removes luminance grain; 0 applies none"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "colorNoiseReduction",
          "label": {
            "zh": "颜色降噪",
            "en": "Color noise reduction"
          },
          "description": {
            "zh": "去掉彩色斑点，0 不降噪",
            "en": "Removes colour speckles; 0 applies none"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        }
      ],
      "implemented": false
    },
    {
      "type": "retouch.heal",
      "opVersion": 1,
      "layerKinds": [
        "retouch"
      ],
      "order": 10,
      "localizable": false,
      "target": "required",
      "name": {
        "zh": "修复画笔",
        "en": "Healing brush"
      },
      "description": {
        "zh": "去掉斑点、杂点：目标里的每个点各修一处，点可以单独开关。没有点时不改变画面",
        "en": "Removes blemishes and specks: each point in the target is healed; points can be toggled individually. No points means no change"
      },
      "params": [
        {
          "name": "mode",
          "label": {
            "zh": "方式",
            "en": "Mode"
          },
          "description": {
            "zh": "heal 修复（融合周围的颜色），clone 仿制（照搬取样处）",
            "en": "heal blends with the surroundings; clone copies the sampled area"
          },
          "value": {
            "type": "choice",
            "options": [
              {
                "value": "heal",
                "label": {
                  "zh": "修复",
                  "en": "Heal"
                }
              },
              {
                "value": "clone",
                "label": {
                  "zh": "仿制",
                  "en": "Clone"
                }
              }
            ],
            "default": "heal"
          }
        }
      ],
      "implemented": false
    }
  ]
}
